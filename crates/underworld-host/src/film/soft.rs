//! Makes the frames of a film softer at its corners and at its beginning, for one that floats with
//! nothing around it. The pixels are multiplied by their alpha, as the compositor wants them.

#[derive(Clone, Copy, Debug, Default)]
pub struct Soft {
    /// Radius of the corners, for each px of the longer side.
    pub corner: f32,
    /// It fades in for so long, s.
    pub fade: f64,
}

/// Light is what is multiplied, but the bytes aren't light.
fn dim(px: &mut [u8], alpha: f32) {
    let k = alpha.powf(1.0 / 2.2);
    px[..3].iter_mut().for_each(|v| *v = (f32::from(*v) * k).round() as u8);
    px[3] = (f32::from(px[3]) * alpha).round() as u8;
}

impl Soft {
    /// `age`: of this frame, from the beginning, s.
    pub fn apply(&self, frame: &mut [u8], w: usize, age: f64) {
        if w == 0 {
            return;
        }
        if age < self.fade {
            let alpha = ((age + 0.01) / self.fade).min(1.0) as f32;
            frame.chunks_exact_mut(4).for_each(|p| dim(p, alpha));
        }
        let h = frame.len() / 4 / w;
        let r = (self.corner * w.max(h) as f32).min(w.min(h) as f32 * 0.5);
        let n = r.ceil() as usize;
        for y in 0..n {
            for x in 0..n {
                // How much of the pixel is inside the circle, about.
                let d = (r - x as f32 - 0.5).max(0.0).hypot((r - y as f32 - 0.5).max(0.0));
                let alpha = (r - d + 0.5).clamp(0.0, 1.0);
                if alpha < 1.0 {
                    for (x, y) in [(x, y), (w - 1 - x, y), (x, h - 1 - y), (w - 1 - x, h - 1 - y)] {
                        dim(&mut frame[(y * w + x) * 4..][..4], alpha);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_are_cut_and_the_rest_is_left_alone() {
        let (w, h) = (640, 360);
        let mut f = vec![255; w * h * 4];
        let soft = Soft { corner: 0.022, fade: 0.1 };
        soft.apply(&mut f, w, 1.0);
        let at = |f: &[u8], x: usize, y: usize| f[(y * w + x) * 4..][..4].to_vec();
        for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            assert_eq!(at(&f, x, y), [0; 4]);
        }
        for (x, y) in [(20, 0), (0, 20), (15, 15), (w / 2, h / 2)] {
            assert_eq!(at(&f, x, y), [255; 4]);
        }
        soft.apply(&mut f, w, 0.04);
        assert_eq!(at(&f, w / 2, h / 2)[3], 128);
        // Tiny ones too, and without any wish nothing happens.
        soft.apply(&mut [255; 16], 2, 0.0);
        let mut f = [9; 64];
        Soft::default().apply(&mut f, 4, 0.0);
        assert_eq!(f, [9; 64]);
    }
}
