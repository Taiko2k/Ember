use super::api::{Api, check};
use crate::runtime::RtEvent;
use ab_glyph::{Font, FontRef, ScaleFont, point};
use anyhow::Result;
use std::io::Cursor;

pub struct Dashboard {
    main: u64,
    thumb: u64,
    active: bool,
}
impl Dashboard {
    pub fn new(api: &Api) -> Result<Self> {
        let mut tab = Self {
            main: 0,
            thumb: 0,
            active: false,
        };
        unsafe {
            check(
                "CreateDashboardOverlay",
                api.overlay.CreateDashboardOverlay.unwrap()(
                    c"org.underworld.host.dashboard".as_ptr().cast_mut(),
                    c"Underworld".as_ptr().cast_mut(),
                    &mut tab.main,
                    &mut tab.thumb,
                ),
            )?;
        }
        let raw = |handle, w, h, mut data: Vec<u8>| {
            check("SetOverlayRaw", unsafe {
                api.overlay.SetOverlayRaw.unwrap()(handle, data.as_mut_ptr().cast(), w, h, 4)
            })
        };
        let result = (|| {
            raw(tab.thumb, 128, 128, thumbnail()?)?;
            raw(tab.main, 768, 192, message()?)?;
            check("dashboard width", unsafe {
                api.overlay.SetOverlayWidthInMeters.unwrap()(tab.main, 1.5)
            })
        })();
        if let Err(e) = result {
            tab.destroy(api);
            return Err(e);
        }
        Ok(tab)
    }
    pub fn poll(&mut self, api: &Api, out: &mut Vec<RtEvent>) {
        let active = unsafe {
            api.overlay.IsDashboardVisible.unwrap()()
                && api.overlay.IsActiveDashboardOverlay.unwrap()(self.main)
        };
        if active && !self.active {
            out.push(RtEvent::Toggle("SteamVR dashboard tab".into()));
        }
        self.active = active;
    }
    pub fn destroy(&self, api: &Api) {
        api.destroy_overlay(self.thumb);
        api.destroy_overlay(self.main);
    }
}

fn thumbnail() -> Result<Vec<u8>> {
    let png = include_bytes!("../../../../data/branding/underworld-mascot-front.png");
    let mut reader = png::Decoder::new(Cursor::new(png)).read_info()?;
    let mut full = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut full)?;
    anyhow::ensure!(
        info.color_type == png::ColorType::Rgba && info.bit_depth == png::BitDepth::Eight,
        "expected RGBA icon"
    );
    let mut out = Vec::with_capacity(128 * 128 * 4);
    for y in 0..128 {
        for x in 0..128 {
            let i = ((y * info.height / 128 * info.width + x * info.width / 128) * 4) as usize;
            out.extend_from_slice(&full[i..i + 4]);
        }
    }
    Ok(out)
}

fn message() -> Result<Vec<u8>> {
    let fonts = underworld_ui::Fonts::embedded();
    let face = FontRef::try_from_slice(&fonts.blobs()[0])?;
    let font = face.as_scaled(48.);
    let text = "Underworld is open in your space";
    let width: f32 = text.chars().map(|c| font.h_advance(font.glyph_id(c))).sum();
    let mut pos = point(
        (768. - width) / 2.,
        96. + (font.ascent() + font.descent()) / 2.,
    );
    let mut pixels = [28, 25, 24, 255].repeat(768 * 192);
    for c in text.chars() {
        let mut glyph = font.scaled_glyph(c);
        glyph.position = pos;
        pos.x += font.h_advance(glyph.id);
        if let Some(shape) = font.outline_glyph(glyph) {
            let min = shape.px_bounds().min;
            shape.draw(|x, y, alpha| {
                let (x, y) = (min.x as i32 + x as i32, min.y as i32 + y as i32);
                if (0..768).contains(&x) && (0..192).contains(&y) {
                    let i = ((y * 768 + x) * 4) as usize;
                    for (dst, src) in pixels[i..i + 3].iter_mut().zip([255., 184., 107.]) {
                        *dst = (*dst as f32 * (1. - alpha) + src * alpha) as u8;
                    }
                }
            });
        }
    }
    Ok(pixels)
}
#[test]
fn tab_pixels() {
    assert_eq!(thumbnail().unwrap().len(), 128 * 128 * 4);
    assert!(
        message()
            .unwrap()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[0] == 255)
    );
}
