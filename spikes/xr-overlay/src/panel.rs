//! Procedurally generated "UI panel" texture used for the quad layer.
//!
//! Content is chosen to make sharpness/filtering problems obvious:
//! - 1 px border and 1 px line grid
//! - 1 px and 2 px checkerboards
//! - rows of pseudo-text (hash-generated 5x7 glyph cells with 1 px strokes)
//! - horizontal/vertical line-pair wedges from 1 px to 4 px pitch

pub const PANEL_W: u32 = 1280;
pub const PANEL_H: u32 = 800;

/// Returns tightly packed RGBA8 pixels, values are sRGB-encoded (upload into an *_SRGB image).
pub fn generate() -> Vec<u8> {
    let (w, h) = (PANEL_W as usize, PANEL_H as usize);
    let mut px = vec![0u8; w * h * 4];
    let mut put = |x: usize, y: usize, c: [u8; 4]| {
        if x < w && y < h {
            px[(y * w + x) * 4..][..4].copy_from_slice(&c);
        }
    };

    const BG: [u8; 4] = [24, 26, 32, 255];
    const FG: [u8; 4] = [235, 238, 245, 255];
    const ACCENT: [u8; 4] = [90, 170, 255, 255];
    const DIM: [u8; 4] = [60, 64, 76, 255];

    // Background with a title bar.
    for y in 0..h {
        for x in 0..w {
            let c = if y < 56 { [36, 40, 52, 255] } else { BG };
            put(x, y, c);
        }
    }
    // 1 px border.
    for x in 0..w {
        put(x, 0, ACCENT);
        put(x, h - 1, ACCENT);
    }
    for y in 0..h {
        put(0, y, ACCENT);
        put(w - 1, y, ACCENT);
    }

    // Pseudo text: glyph cells 6x9 px (5x7 glyph + spacing), words of 2..8 glyphs.
    let mut seed = 0x9E37_79B9u32;
    let mut rand = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let draw_text_line = |px_put: &mut dyn FnMut(usize, usize, [u8; 4]),
                              x0: usize,
                              y0: usize,
                              max_w: usize,
                              scale: usize,
                              color: [u8; 4],
                              rand: &mut dyn FnMut() -> u32| {
        let mut x = x0;
        while x + 6 * scale * 3 < x0 + max_w {
            let word = 2 + (rand() % 7) as usize;
            for _ in 0..word {
                let bits = rand();
                // 5x7 glyph: build a plausible glyph from 3 strokes (vertical, horizontal, dot)
                for gy in 0..7 {
                    for gx in 0..5 {
                        let v = (bits >> (gy * 3 + gx % 3)) & 1 == 1;
                        let stem = gx == (bits as usize >> 21) % 5;
                        let bar = gy == (bits as usize >> 24) % 7;
                        if (v && (gx + gy) % 2 == 0) || stem || bar {
                            for sy in 0..scale {
                                for sx in 0..scale {
                                    px_put(x + gx * scale + sx, y0 + gy * scale + sy, color);
                                }
                            }
                        }
                    }
                }
                x += 6 * scale;
            }
            x += 6 * scale; // space
        }
    };

    // Title (2x scale) + body text (1x scale) in the left column.
    draw_text_line(&mut put, 20, 20, 600, 2, FG, &mut rand);
    for row in 0..40 {
        let color = if row % 7 == 0 { ACCENT } else { FG };
        draw_text_line(&mut put, 20, 80 + row * 14, 600, 1, color, &mut rand);
    }

    // Right column: test patterns.
    let rx = 680;
    // 1 px checker 128x128
    for y in 0..128 {
        for x in 0..128 {
            put(rx + x, 80 + y, if (x + y) % 2 == 0 { FG } else { BG });
        }
    }
    // 2 px checker 128x128
    for y in 0..128 {
        for x in 0..128 {
            put(rx + 150 + x, 80 + y, if (x / 2 + y / 2) % 2 == 0 { FG } else { BG });
        }
    }
    // 8 px checker 128x128
    for y in 0..128 {
        for x in 0..128 {
            put(rx + 300 + x, 80 + y, if (x / 8 + y / 8) % 2 == 0 { FG } else { DIM });
        }
    }
    // Line-pair wedges: pitch 1..4 px, vertical lines then horizontal lines.
    for (i, pitch) in (1..=4usize).enumerate() {
        for y in 0..100 {
            for x in 0..120 {
                let on = (x / pitch) % 2 == 0;
                put(rx + i * 140 + x, 240 + y, if on { FG } else { BG });
                let on_h = (y / pitch) % 2 == 0;
                put(rx + i * 140 + x, 360 + y, if on_h { FG } else { BG });
            }
        }
    }
    // 1 px grid, 16 px cells.
    for y in 0..300 {
        for x in 0..560 {
            if x % 16 == 0 || y % 16 == 0 {
                put(rx + x, 480 + y, DIM);
            }
        }
    }
    // Diagonal lines over the grid (aliasing check).
    for t in 0..300 {
        put(rx + t, 480 + t, ACCENT);
        put(rx + 559 - t, 480 + t, ACCENT);
    }
    px
}
