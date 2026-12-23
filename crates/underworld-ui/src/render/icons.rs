//! Icon rasterization (resvg) and the small built-in symbolic icon set (FEATURES 12.4).
//! Built-ins are white-on-transparent so a `tint` recolours them; ids are `icon:<name>`.

use super::ImageData;
use resvg::{tiny_skia, usvg};

const WRAP: (&str, &str) = (
    "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='#fff'>",
    "</svg>",
);

/// Every glyph is an outline in a 24-unit box with this one stroke width and round caps; only
/// the app grid's dots and the Underworld flame are filled.
#[cfg(test)]
const STROKE: &str = "stroke-width='1.7'";

fn body(id: &str) -> Option<&'static str> {
    Some(match id {
        // 3x3 dot grid (Show Apps)
        "icon:apps" => {
            "<circle cx='5' cy='5' r='2'/><circle cx='12' cy='5' r='2'/><circle cx='19' cy='5' r='2'/><circle cx='5' cy='12' r='2'/><circle cx='12' cy='12' r='2'/><circle cx='19' cy='12' r='2'/><circle cx='5' cy='19' r='2'/><circle cx='12' cy='19' r='2'/><circle cx='19' cy='19' r='2'/>"
        }
        "icon:chevron-left" => {
            "<path d='M15 4l-8 8 8 8' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:chevron-right" => {
            "<path d='M9 4l8 8-8 8' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:volume" => {
            "<path d='M3.5 9.5v5h3.5l4.5 3.8V5.7L7 9.5zM15 9a4.4 4.4 0 010 6M17.7 6.3a8.2 8.2 0 010 11.4' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:volume-off" => {
            "<path d='M3.5 9.5v5h3.5l4.5 3.8V5.7L7 9.5zM15.5 9.5l5 5M20.5 9.5l-5 5' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:microphone" => {
            "<rect x='9' y='2.8' width='6' height='11.2' rx='3' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><path d='M5.5 11.5a6.5 6.5 0 0013 0M12 18v3.2' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:settings" => {
            "<path d='M10.3 2h3.4l.5 2.6 1.7.7 2.2-1.5 2.4 2.4-1.5 2.2.7 1.7 2.6.5v3.4l-2.6.5-.7 1.7 1.5 2.2-2.4 2.4-2.2-1.5-1.7.7-.5 2.6h-3.4l-.5-2.6-1.7-.7-2.2 1.5-2.4-2.4 1.5-2.2-.7-1.7L2 13.7v-3.4l2.6-.5.7-1.7-1.5-2.2 2.4-2.4 2.2 1.5 1.7-.7z' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><circle cx='12' cy='12' r='3.2' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:search" => {
            "<circle cx='10.5' cy='10.5' r='6.5' fill='none' stroke='#fff' stroke-width='1.7'/><path d='M15.4 15.4l5 5' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round'/>"
        }
        "icon:info" => {
            "<circle cx='12' cy='12' r='9' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><path d='M12 11v5.5M12 7.6v.1' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:keyboard" => {
            "<rect x='2' y='6' width='20' height='12' rx='2.5' fill='none' stroke='#fff' stroke-width='1.7'/><path d='M6 10h1M10 10h1M14 10h1M18 10h0M7 14h10' stroke='#fff' stroke-width='1.7' stroke-linecap='round'/>"
        }
        "icon:controller" => {
            "<path d='M7 6h10a5 5 0 015 5v3a3.5 3.5 0 01-6.2 2.2L14 14h-4l-1.8 2.2A3.5 3.5 0 012 14v-3a5 5 0 015-5z' fill='none' stroke='#fff' stroke-width='1.7' stroke-linejoin='round'/><path d='M7 9.5v3M5.5 11h3M16 10h0M18 12h0' stroke='#fff' stroke-width='1.7' stroke-linecap='round'/>"
        }
        "icon:check" => {
            "<path d='M4 12.5l5 5L20 6.5' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        // Keyboard keys (FEATURES 7.3: special keys are icons)
        "icon:backspace" => {
            "<path d='M9 5h11a1.5 1.5 0 011.5 1.5v11A1.5 1.5 0 0120 19H9l-6.5-7z' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><path d='M11.5 9.5l5 5M16.5 9.5l-5 5' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:enter" => {
            "<path d='M19.5 5v6.5a2 2 0 01-2 2H5' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><path d='M9 9.5l-4 4 4 4' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:shift" => {
            "<path d='M12 3.5l8 8.5h-4.5v8h-7v-8H4z' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:caps" => {
            "<path d='M12 3.5l7.5 7.5h-4v5h-7v-5h-4z' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><path d='M8.5 20.5h7' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:tab" => {
            "<path d='M3.5 12h15M14 7.5l4.5 4.5-4.5 4.5M20.5 6v12' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:arrow-left" => {
            "<path d='M19 12H5M10.5 6.5L5 12l5.5 5.5' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:arrow-right" => {
            "<path d='M5 12h14M13.5 6.5L19 12l-5.5 5.5' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:arrow-up" => {
            "<path d='M12 19V5M6.5 10.5L12 5l5.5 5.5' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:arrow-down" => {
            "<path d='M12 5v14M6.5 13.5L12 19l5.5-5.5' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        // Window buttons (FEATURES 4.14): same stroke and round caps as the other glyphs
        "icon:close" => {
            "<path d='M6 6l12 12M18 6L6 18' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:minimize" => {
            "<path d='M6 12h12' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        // Media bars
        "icon:play" => {
            "<path d='M8 5v14l11-7z' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:pause" => {
            "<path d='M7 5h3v14H7zM14 5h3v14h-3z' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:previous" => {
            "<path d='M18.5 5.5v13L8.5 12zM5.5 5.5v13' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:next" => {
            "<path d='M5.5 5.5v13l10-6.5zM18.5 5.5v13' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        // Dashboard rail (concept2): outline glyphs
        "icon:home" => {
            "<path d='M3.5 11L12 4l8.5 7M6 9.5V20h4.5v-5.5h3V20H18V9.5' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:desktop" => {
            "<rect x='3' y='4' width='18' height='12.5' rx='2' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><path d='M12 16.5V20M8 20h8' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:hide-all" => {
            "<path d='M12 3v10M8 9l4 4 4-4M4 17h16v3H4z' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:rail-settings" => {
            "<path d='M10.3 2h3.4l.5 2.6 1.7.7 2.2-1.5 2.4 2.4-1.5 2.2.7 1.7 2.6.5v3.4l-2.6.5-.7 1.7 1.5 2.2-2.4 2.4-2.2-1.5-1.7.7-.5 2.6h-3.4l-.5-2.6-1.7-.7-2.2 1.5-2.4-2.4 1.5-2.2-.7-1.7L2 13.7v-3.4l2.6-.5.7-1.7-1.5-2.2 2.4-2.4 2.2 1.5 1.7-.7z' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><circle cx='12' cy='12' r='3.2' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:windows" => {
            "<rect x='3.5' y='8.5' width='12' height='11' rx='2' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><path d='M8.5 8.5V6.5a2 2 0 012-2h8a2 2 0 012 2v8a2 2 0 01-2 2h-3' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:grid" => {
            "<rect x='4' y='4' width='6.5' height='6.5' rx='1.6' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><rect x='13.5' y='4' width='6.5' height='6.5' rx='1.6' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><rect x='4' y='13.5' width='6.5' height='6.5' rx='1.6' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><rect x='13.5' y='13.5' width='6.5' height='6.5' rx='1.6' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:record" => {
            "<circle cx='12' cy='12' r='9' fill='none' stroke='#fff' stroke-width='1.7'/><circle cx='12' cy='12' r='3.2' fill='none' stroke='#fff' stroke-width='1.7'/>"
        }
        "icon:patchbay" => {
            "<rect x='3' y='4' width='5.5' height='4.5' rx='1' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><rect x='3' y='15.5' width='5.5' height='4.5' rx='1' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><rect x='15.5' y='9.75' width='5.5' height='4.5' rx='1' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><path d='M8.5 6.25h2.5a2 2 0 012 2v3.75h2.5M8.5 17.75h2.5a2 2 0 002-2V12' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:activity" => {
            "<path d='M2.5 12.5h4l2.5-6 5 12 2.5-6h5' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:power" => {
            "<path d='M12 3.5v8M7 6.2a7.5 7.5 0 1010 0' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:headset" => {
            "<path d='M3 9a2 2 0 012-2h14a2 2 0 012 2v6a2 2 0 01-2 2h-3.5l-2-2.5h-3l-2 2.5H5a2 2 0 01-2-2z' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:wand" => {
            "<circle cx='12' cy='7' r='3.5' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><path d='M12 10.5V21' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        "icon:tracker" => {
            "<path d='M12 3l7.5 4.3v9.4L12 21l-7.5-4.3V7.3z' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/><circle cx='12' cy='12' r='2.5' fill='none' stroke='#fff' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        // Underworld symbol: a leaning flame tilted 30° so it reads as a drifting spark
        "icon:underworld" => {
            "<path transform='rotate(30 12 12) translate(1.2 1.2) scale(0.9)' d='M13 1.5C13.8 5 17 7 18.6 10.4C20.6 14.8 18.2 21.8 12 21.8C6.6 21.8 4 17.6 5 13.4C5.6 10.9 7.4 9.4 7.6 7C9.6 8.4 10.4 10.6 10.2 12.6C12.8 10.6 14 6.2 13 1.5Z'/>"
        }
        _ => return None,
    })
}

pub fn builtin(id: &str) -> Option<String> {
    body(id).map(|b| format!("{}{}{}", WRAP.0, b, WRAP.1))
}

/// Rasterize to a square RGBA8 slot. The RGB channels encode linear-premultiplied values
/// so Vulkan's sRGB decoding and texture filtering produce linear-premultiplied samples.
/// Whether a rasterized icon is one colour (a symbolic icon, which a tint recolours) rather
/// than a full-colour one. Checks the hue spread of the clearly visible pixels.
pub fn is_monochrome(rgba: &[u8]) -> bool {
    let mut spread = 0u8;
    for p in rgba.chunks_exact(4) {
        // Only near-opaque pixels: the channels hold sRGB-encoded premultiplied values, which
        // exaggerate hue differences on soft edges.
        if p[3] < 224 {
            continue;
        }
        let (mx, mn) = (p[0].max(p[1]).max(p[2]), p[0].min(p[1]).min(p[2]));
        spread = spread.max(mx - mn);
        if spread > 40 {
            return false;
        }
    }
    true
}

pub fn rasterize(data: ImageData, px: u32) -> Option<(u32, u32, Vec<u8>)> {
    let px = px.clamp(1, 1024);
    let mut pm = tiny_skia::Pixmap::new(px, px)?;
    match data {
        ImageData::Svg(bytes) => {
            let tree = usvg::Tree::from_data(&bytes, &usvg::Options::default()).ok()?;
            let sz = tree.size();
            let s = (px as f32 / sz.width()).min(px as f32 / sz.height());
            let tx = (px as f32 - sz.width() * s) * 0.5;
            let ty = (px as f32 - sz.height() * s) * 0.5;
            resvg::render(
                &tree,
                tiny_skia::Transform::from_scale(s, s).post_translate(tx, ty),
                &mut pm.as_mut(),
            );
        }
        ImageData::Png(bytes) => {
            let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
            dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
            let mut rd = dec.read_info().ok()?;
            let mut buf = vec![0; rd.output_buffer_size()?];
            let info = rd.next_frame(&mut buf).ok()?;
            let (w, h) = (info.width, info.height);
            let rgba: Vec<u8> = match info.color_type {
                png::ColorType::Rgba => buf[..(w * h * 4) as usize].to_vec(),
                png::ColorType::Rgb => buf
                    .chunks(3)
                    .take((w * h) as usize)
                    .flat_map(|c| [c[0], c[1], c[2], 255])
                    .collect(),
                png::ColorType::GrayscaleAlpha => buf
                    .chunks(2)
                    .take((w * h) as usize)
                    .flat_map(|c| [c[0], c[0], c[0], c[1]])
                    .collect(),
                png::ColorType::Grayscale => buf
                    .iter()
                    .take((w * h) as usize)
                    .flat_map(|c| [*c, *c, *c, 255])
                    .collect(),
                _ => return None,
            };
            let mut src = tiny_skia::Pixmap::new(w, h)?;
            for (d, s) in src.pixels_mut().iter_mut().zip(rgba.chunks(4)) {
                *d = tiny_skia::ColorU8::from_rgba(s[0], s[1], s[2], s[3]).premultiply();
            }
            // halve until within 2x of the target, then a bicubic fit (avoids aliasing)
            while src.width() > px * 2 && src.height() > px * 2 {
                src = halve(&src)?;
            }
            let s = (px as f32 / src.width() as f32).min(px as f32 / src.height() as f32);
            let tx = (px as f32 - src.width() as f32 * s) * 0.5;
            let ty = (px as f32 - src.height() as f32 * s) * 0.5;
            let paint = tiny_skia::PixmapPaint {
                quality: tiny_skia::FilterQuality::Bicubic,
                ..Default::default()
            };
            pm.draw_pixmap(
                0,
                0,
                src.as_ref(),
                &paint,
                tiny_skia::Transform::from_scale(s, s).post_translate(tx, ty),
                None,
            );
        }
    }
    let mut rgba = pm.take();
    for p in rgba.chunks_exact_mut(4) {
        let alpha = f32::from(p[3]) / 255.0;
        if alpha > 0.0 && alpha < 1.0 {
            for channel in &mut p[..3] {
                let straight = (f32::from(*channel) / (255.0 * alpha)).clamp(0.0, 1.0);
                let linear = super::srgb_to_lin(straight) * alpha;
                let encoded = if linear <= 0.0031308 {
                    linear * 12.92
                } else {
                    1.055 * linear.powf(1.0 / 2.4) - 0.055
                };
                *channel = (encoded * 255.0).round() as u8;
            }
        }
    }
    Some((px, px, rgba))
}

fn halve(p: &tiny_skia::Pixmap) -> Option<tiny_skia::Pixmap> {
    let (w, h) = (p.width() / 2, p.height() / 2);
    let mut o = tiny_skia::Pixmap::new(w, h)?;
    let sw = p.width() as usize;
    for y in 0..h as usize {
        for x in 0..w as usize {
            let mut a = [0u32; 4];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let s = p.pixels()[(y * 2 + dy) * sw + x * 2 + dx];
                a[0] += s.red() as u32;
                a[1] += s.green() as u32;
                a[2] += s.blue() as u32;
                a[3] += s.alpha() as u32;
            }
            o.pixels_mut()[y * w as usize + x] = tiny_skia::PremultipliedColorU8::from_rgba(
                (a[0] / 4) as u8,
                (a[1] / 4) as u8,
                (a[2] / 4) as u8,
                (a[3] / 4) as u8,
            )?;
        }
    }
    Some(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_button_glyphs_share_the_stroke_and_round_caps() {
        for id in ["icon:close", "icon:minimize", "icon:arrow-left", "icon:volume", "icon:settings", "icon:power", "icon:check", "icon:hide-all", "icon:keyboard", "icon:play", "icon:pause", "icon:previous", "icon:next"] {
            let svg = builtin(id).unwrap_or_else(|| panic!("{id}"));
            assert!(svg.contains("stroke-width='1.7'") && svg.contains("stroke-linecap='round'"), "{id}");
        }
        for id in ["icon:close", "icon:minimize"] {
            let (w, h, px) = rasterize(ImageData::Svg(builtin(id).unwrap().into_bytes()), 48).unwrap();
            assert_eq!((w, h), (48, 48));
            assert!(px.chunks(4).any(|p| p[3] == 255), "{id} draws something");
        }
    }
}

#[cfg(test)]
mod mono_tests {
    #[test]
    fn symbolic_and_colour_icons() {
        let grey = [[36, 31, 49, 255], [0, 0, 0, 0], [9, 2, 30, 60]].concat();
        assert!(super::is_monochrome(&grey));
        let colour = [[46, 52, 54, 255], [230, 60, 30, 255]].concat();
        assert!(!super::is_monochrome(&colour));
    }
}
