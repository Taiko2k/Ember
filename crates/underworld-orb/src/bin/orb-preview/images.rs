use anyhow::Result;
use ash::vk;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

pub fn stars(size: u32, area: vk::Rect2D) -> Vec<u8> {
    const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    let width = area.extent.width;
    let height = area.extent.height;
    let mut bg = Vec::with_capacity((width * height * 3) as usize);
    for row in 0..height {
        for column in 0..width {
            let px = column + area.offset.x as u32;
            let py = row + area.offset.y as u32;
            let x = px as f32 / size as f32;
            let y = py as f32 / size as f32;
            let violet = (-29.0 * ((x - 0.72).powi(2) + (y - 0.34).powi(2))).exp();
            let indigo = (-19.0 * ((x - 0.23).powi(2) + (y - 0.72).powi(2))).exp();
            let vignette = (1.0 - 1.12 * ((x - 0.5).powi(2) + (y - 0.5).powi(2))).max(0.0);
            let dither =
                (f32::from(BAYER[(py % 4) as usize][(px % 4) as usize]) + 0.5) / 16.0 - 0.5;
            for (base, v, i) in [(9.0, 4.0, 1.0), (10.0, 3.0, 2.0), (14.0, 8.0, 8.0)] {
                bg.push(((base + violet * v + indigo * i) * vignette + dither).round() as u8);
            }
        }
    }
    for i in 0..1450 {
        let cx = (hash(5 * i + 1) % size) as i32 - area.offset.x;
        let cy = (hash(5 * i + 2) % size) as i32 - area.offset.y;
        if cx < -4 || cy < -4 || cx >= width as i32 + 4 || cy >= height as i32 + 4 {
            continue;
        }
        let class = (hash(5 * i + 3) & 255) as f32 / 255.0;
        let brightness = 15.0 + 146.0 * class.powi(6);
        let radius = 0.48 + 0.82 * class.powi(5);
        let warm = hash(5 * i + 4) & 1 != 0;
        for dy in -4..=4 {
            for dx in -4..=4 {
                let x = cx + dx;
                let y = cy + dy;
                if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
                    continue;
                }
                let distance = (dx * dx + dy * dy) as f32;
                let intensity = brightness * (-distance / (radius * radius)).exp();
                let index = ((y as u32 * width + x as u32) * 3) as usize;
                let tint = if warm {
                    [1.0, 0.90, 0.76]
                } else {
                    [0.76, 0.89, 1.0]
                };
                for (channel, tint) in bg[index..index + 3].iter_mut().zip(tint) {
                    *channel = channel.saturating_add((intensity * tint).round() as u8);
                }
            }
        }
    }
    bg
}

fn hash(mut x: u32) -> u32 {
    x = (x ^ (x >> 16)).wrapping_mul(0x7feb352d);
    x = (x ^ (x >> 15)).wrapping_mul(0x846ca68b);
    x ^ (x >> 16)
}

/// The render target stores sRGB-encoded, premultiplied RGB with linear alpha.
/// Composite in linear light, as if the star field had been drawn into the pass.
pub fn composite(foreground: Vec<u8>, background: &[u8]) -> Vec<u8> {
    let linear = std::array::from_fn::<_, 256, _>(|i| {
        let x = i as f32 / 255.0;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    });
    let mut out = background.to_vec();
    for (fg, dst) in foreground
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<3>().0)
    {
        let uncovered = 1.0 - f32::from(fg[3]) / 255.0;
        if fg[3] == 0 {
            continue;
        }
        for (src, dst) in fg.iter().zip(dst) {
            let value = linear[*src as usize] + uncovered * linear[*dst as usize];
            let srgb = if value <= 0.0031308 {
                value * 12.92
            } else {
                1.055 * value.powf(1.0 / 2.4) - 0.055
            };
            *dst = (srgb * 255.0).round() as u8;
        }
    }
    out
}

pub fn center_crop(rgb: &[u8], side: u32, crop: u32) -> Vec<u8> {
    let first = ((side - crop) / 2) as usize;
    rgb.chunks_exact(side as usize * 3)
        .skip(first)
        .take(crop as usize)
        .flat_map(|row| row[first * 3..(first + crop as usize) * 3].iter().copied())
        .collect()
}

pub fn enlarge_2x(rgb: &[u8], side: u32) -> Vec<u8> {
    let side = side as usize;
    let mut enlarged = Vec::with_capacity(side * side * 12);
    for y in 0..side * 2 {
        let top = y / 2;
        let bottom = y.div_ceil(2).min(side - 1);
        for x in 0..side * 2 {
            let left = x / 2;
            let right = x.div_ceil(2).min(side - 1);
            for c in 0..3 {
                let value = |row, col| u16::from(rgb[(row * side + col) * 3 + c]);
                let sum = value(top, left)
                    + value(top, right)
                    + value(bottom, left)
                    + value(bottom, right);
                enlarged.push(((sum + 2) / 4) as u8);
            }
        }
    }
    enlarged
}

pub fn sheet(frames: &[Vec<u8>], side: u32, columns: usize) -> Vec<u8> {
    let stride = side as usize * 3;
    let mut rgb = Vec::with_capacity(stride * side as usize * frames.len());
    for row in frames.chunks_exact(columns) {
        for y in 0..side as usize {
            for frame in row {
                rgb.extend_from_slice(&frame[y * stride..(y + 1) * stride]);
            }
        }
    }
    rgb
}

fn encoder(path: &Path, width: u32, height: u32) -> Result<png::Encoder<'static, BufWriter<File>>> {
    let mut encoder = png::Encoder::new(BufWriter::new(File::create(path)?), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    Ok(encoder)
}

pub fn write_png(path: &Path, width: u32, height: u32, rgb: &[u8]) -> Result<()> {
    let mut writer = encoder(path, width, height)?.write_header()?;
    writer.write_image_data(rgb)?;
    writer.finish()?;
    Ok(())
}

pub fn write_animation(path: &Path, side: u32, fps: u16, frames: &[Vec<u8>]) -> Result<()> {
    let mut encoder = encoder(path, side, side)?;
    encoder.set_animated(frames.len() as u32, 0)?;
    encoder.set_frame_delay(1, fps)?;
    let mut writer = encoder.write_header()?;
    for rgb in frames {
        writer.write_image_data(rgb)?;
    }
    writer.finish()?;
    Ok(())
}
