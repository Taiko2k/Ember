//! Cover art: a player's `mpris:artUrl` (a local file, an embedded `data:` image or an https
//! link) read with size limits, cropped to a square and shrunk. Covers stay in memory only, and
//! their addresses are never logged: they can tell what the user listens to.

use std::io::Read;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::time::Duration;

/// Largest encoded image and longest side that are read.
const MAX_BYTES: u64 = 12 << 20;
const MAX_SIDE: usize = 4096;
/// Largest picture that is decoded, whatever its shape (4 bytes each).
const MAX_PIXELS: usize = 64_000_000;
/// Covers are kept at most this many px a side.
const SIDE: usize = 256;
const WEB_TIMEOUT: Duration = Duration::from_secs(6);

/// Does showing this cover need the network?
pub fn is_web(url: &str) -> bool {
    url.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://"))
}

/// The cover at `url` as a square PNG. `None`: missing, too large, or a format Underworld can't read
/// (it reads PNG and JPEG). Blocks on the disk or the network.
pub fn load(url: &str, web_allowed: bool) -> Option<Vec<u8>> {
    let bytes = if is_web(url) {
        if !web_allowed {
            return None;
        }
        fetch(url)?
    } else if let Some(data) = url.strip_prefix("data:") {
        let (kind, body) = data.split_once(',')?;
        if !kind.ends_with(";base64") || body.len() as u64 > MAX_BYTES * 4 / 3 + 4 {
            return None;
        }
        base64(body)?
    } else {
        let path = file_path(url)?;
        // A pipe or device would block forever.
        if !std::fs::metadata(&path).ok()?.is_file() {
            return None;
        }
        let mut b = Vec::new();
        std::fs::File::open(path).ok()?.take(MAX_BYTES + 1).read_to_end(&mut b).ok()?;
        b
    };
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    square_png(&bytes)
}

fn fetch(url: &str) -> Option<Vec<u8>> {
    let agent: ureq::Agent = ureq::Agent::config_builder().https_only(true).timeout_global(Some(WEB_TIMEOUT)).user_agent("underworld").build().into();
    agent.get(url).call().ok()?.body_mut().with_config().limit(MAX_BYTES).read_to_vec().ok()
}

/// The path of a `file:` URL on this machine (or a plain absolute path).
fn file_path(url: &str) -> Option<PathBuf> {
    if url.starts_with('/') {
        return Some(url.into());
    }
    let rest = url.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let b = rest.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |at: usize| b.get(at).and_then(|c| (*c as char).to_digit(16));
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(hi), Some(lo)) => {
                out.push((hi * 16 + lo) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    Some(std::ffi::OsString::from_vec(out).into())
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            c if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        acc = (acc << 6 | v as u32) & 0xFFFFFF;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// Width, height and RGBA pixels of a PNG or JPEG (told apart by content, not by name).
pub fn decode(bytes: &[u8], max_side: usize) -> Option<(usize, usize, Vec<u8>)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
        dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut rd = dec.read_info().ok()?;
        let (w, h) = (rd.info().width as usize, rd.info().height as usize);
        if w == 0 || h == 0 || w > max_side || h > max_side || w * h > MAX_PIXELS {
            return None;
        }
        let mut buf = vec![0; rd.output_buffer_size()?];
        let info = rd.next_frame(&mut buf).ok()?;
        let n = info.color_type.samples();
        let rgba = buf.chunks_exact(n).take(w * h).flat_map(|c| match n {
            1 => [c[0], c[0], c[0], 255],
            2 => [c[0], c[0], c[0], c[1]],
            3 => [c[0], c[1], c[2], 255],
            _ => [c[0], c[1], c[2], c[3]],
        });
        return Some((w, h, rgba.collect()));
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        use zune_jpeg::zune_core::{colorspace::ColorSpace, options::DecoderOptions};
        let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA).set_max_width(max_side).set_max_height(max_side);
        let mut dec = zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(bytes), opts);
        dec.decode_headers().ok()?;
        if dec.info().is_none_or(|i| i.width as usize * i.height as usize > MAX_PIXELS) {
            return None;
        }
        let px = dec.decode().ok()?;
        let info = dec.info()?;
        return Some((info.width as usize, info.height as usize, px));
    }
    None
}

/// The middle square of an image, at most [`SIDE`] px, as PNG.
fn square_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let (w, h, px) = decode(bytes, MAX_SIDE)?;
    let side = w.min(h);
    if side == 0 || px.len() < w * h * 4 {
        return None;
    }
    let (x0, y0) = ((w - side) / 2, (h - side) / 2);
    let n = side.min(SIDE);
    let mut out = Vec::with_capacity(n * n * 4);
    for y in 0..n {
        for x in 0..n {
            // The average of the source pixels this one covers.
            let (xs, ys) = (x * side / n..(x + 1) * side / n, y * side / n..(y + 1) * side / n);
            let count = (xs.len() * ys.len()) as u32;
            let mut sum = [0u32; 4];
            for sy in ys {
                for sx in xs.clone() {
                    let at = ((y0 + sy) * w + x0 + sx) * 4;
                    for (s, p) in sum.iter_mut().zip(&px[at..at + 4]) {
                        *s += *p as u32;
                    }
                }
            }
            out.extend(sum.map(|s| (s / count) as u8));
        }
    }
    encode(n, &out)
}

fn encode(side: usize, rgba: &[u8]) -> Option<Vec<u8>> {
    let mut png = Vec::new();
    let mut enc = png::Encoder::new(&mut png, side as u32, side as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().ok()?.write_image_data(rgba).ok()?;
    Some(png)
}

/// A made-up cover for `--fake-bridge`: a sun over water.
pub fn sample(sky: [u8; 3], sun: [u8; 3]) -> Option<Vec<u8>> {
    let n = SIDE as i32;
    let px: Vec<u8> = (0..n * n)
        .flat_map(|i| {
            let (x, y) = (i % n, i / n);
            let water = y > n * 6 / 10;
            let disc = (x - n / 2).pow(2) + (y - n * 55 / 100).pow(2) < (n / 4).pow(2);
            let c = if disc && (!water || y % 16 < 6) { sun } else { sky };
            let shade = if water { 2 } else { 3 };
            let c = if disc { c } else { c.map(|v| (v as u16 * shade / 3) as u8) };
            [c[0], c[1], c[2], 255]
        })
        .collect();
    encode(SIDE, &px)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, w, h);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        let px: Vec<u8> = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).flat_map(|(x, y)| f(x, y)).collect();
        e.write_header().unwrap().write_image_data(&px).unwrap();
        out
    }

    #[test]
    fn wide_covers_are_cropped_and_shrunk() {
        // Red bars left and right of a blue 600 px square.
        let wide = png(1000, 600, |x, _| if (200..800).contains(&x) { [0, 0, 255] } else { [255, 0, 0] });
        let (w, h, px) = decode(&square_png(&wide).unwrap(), MAX_SIDE).unwrap();
        assert_eq!((w, h), (SIDE, SIDE));
        assert!(px.chunks(4).all(|p| p == [0, 0, 255, 255]));
        let (w, ..) = decode(&square_png(&png(40, 90, |_, _| [9, 9, 9])).unwrap(), MAX_SIDE).unwrap();
        assert_eq!(w, 40, "small covers are not enlarged");
    }

    #[test]
    fn unreadable_covers_are_refused() {
        assert!(square_png(b"RIFF....WEBP").is_none());
        assert!(square_png(b"").is_none());
        assert!(square_png(&png(5000, 1, |_, _| [0; 3])).is_none(), "too wide");
        assert!(load("file:///dev/zero", true).is_none(), "not a regular file");
        assert!(load("http://127.0.0.1/a.png", true).is_none(), "https only");
        assert!(load("https://127.0.0.1:1/a.png", false).is_none(), "web covers off");
    }

    #[test]
    fn addresses() {
        assert_eq!(file_path("file:///a%20b/%C3%A9.jpg").unwrap(), PathBuf::from("/a b/é.jpg"));
        assert_eq!(file_path("file:///100%.png").unwrap(), PathBuf::from("/100%.png"));
        assert_eq!(file_path("file://localhost/x").unwrap(), PathBuf::from("/x"));
        assert_eq!(file_path("file://server/x"), None);
        assert!(is_web("HTTPS://x/y") && !is_web("http://x/y") && !is_web("é"));
        assert_eq!(base64("aGk+/w==").unwrap(), b"hi>\xff");
        assert!(base64("a*b").is_none());
    }

    #[test]
    fn embedded_and_local_covers_load() {
        let img = png(8, 8, |_, _| [1, 2, 3]);
        let p = std::env::temp_dir().join(format!("underworld cover {}", std::process::id()));
        std::fs::write(&p, &img).unwrap();
        let url = format!("file://{}", p.display()).replace(' ', "%20");
        assert!(load(&url, false).is_some());
        std::fs::remove_file(&p).unwrap();
        assert!(load(&url, false).is_none());
        assert!(load("data:image/png;base64,aGk=", false).is_none(), "not an image");
        assert!(sample([90, 70, 180], [240, 150, 120]).is_some());
    }
}
