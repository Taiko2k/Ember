//! The picture in a sound file, if there is one: ffmpeg takes it out and makes it small.

use std::io::Read;
use std::path::Path;
use std::time::Instant;

use crate::sound::player::ffmpeg::{self, CONTAINERS, INPUT, TURN, WAIT};
use crate::sound::player::source;

const SIDE: &str = "scale=384:384:force_original_aspect_ratio=decrease";
const MOST: usize = 4 << 20;

/// As a PNG with its size. Takes some 50 ms: not for the frame loop.
pub fn cover(path: &Path) -> Option<(Vec<u8>, (u32, u32))> {
    let file = source::open(path).ok()?;
    #[rustfmt::skip]
    let mut r = ffmpeg::start("ffmpeg", &file, &[
        "-nostdin", "-v", "quiet", "-max_alloc", "268435456", "-threads", "1",
        "-protocol_whitelist", "file", "-format_whitelist", CONTAINERS, "-i", INPUT,
        "-map", "0:v:0", "-frames:v", "1", "-vf", SIDE, "-c:v", "png", "-pix_fmt", "rgba", "-f", "image2pipe", "pipe:1",
    ]).ok()?;
    let pipe = r.child.stdout.as_mut()?;
    let (start, mut png, mut part) = (Instant::now(), Vec::new(), [0; 32 << 10]);
    loop {
        if start.elapsed() > WAIT || png.len() > MOST {
            return None;
        }
        if ffmpeg::ready(pipe, TURN) {
            match pipe.read(&mut part).ok()? {
                0 => break,
                n => png.extend_from_slice(&part[..n]),
            }
        }
    }
    let side = |at: usize| Some(u32::from_be_bytes(png.get(at..at + 4)?.try_into().ok()?)).filter(|s| *s > 0);
    let size = (side(16)?, side(20)?);
    Some((png, size))
}
