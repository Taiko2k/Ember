//! The symbol in a placeholder slot (FEATURES 2.24): the app's icon, else the Ember flame, drawn
//! once by the ember-ui renderer into a small swapchain per icon id and shown as a quad layer in
//! the middle of each slot whose window isn't ready. It breathes by size (quad layers have no
//! opacity). The slot's border is drawn separately by [`super::border`].

use std::collections::HashMap;

use anyhow::Result;
use ash::vk;
use ember_proto::display::{DisplayList, Image, Primitive, Rect, Rgba};
use ember_ui::render::Renderer;
use glam::{Quat, Vec3};

use crate::gfx::device::VkContext;
use crate::gfx::ui::{UiGfx, glass_view};
use crate::xr::layers::Layer;
use crate::xr::swapchain::{Chain, Factory};

/// The Ember symbol's id (built into ember-ui).
pub const EMBER_ICON: &str = "icon:ember";
/// Logical size of the symbol image and its supersampling.
const LOGICAL: f32 = 96.0;
const SCALE: f32 = 2.0;
const BORDER: u32 = 2;
/// Amber of the palette (primary / accent).
const AMBER: Rgba = Rgba([0xFF, 0xB8, 0x6B, 0xFF]);
/// Breathing period (s) and the size range (fraction of full size).
pub const BREATH_SECS: f64 = 2.4;
pub const BREATH_MIN: f32 = 0.86;
/// The symbol's side as a fraction of the slot's shorter side, within these limits (m).
const SIDE_FRACTION: f32 = 0.28;
const SIDE_MIN_M: f32 = 0.05;
const SIDE_MAX_M: f32 = 0.16;
/// The symbol sits this far (m) behind the slot's plane, so a window fading in covers it.
const BEHIND_M: f32 = 0.003;

/// Size factor of the breathing symbol at time `t` (seconds): BREATH_MIN..1, smooth.
pub fn breath(t: f64) -> f32 {
    let w = 0.5 - 0.5 * (t / BREATH_SECS * std::f64::consts::TAU).cos();
    BREATH_MIN + (1.0 - BREATH_MIN) * w as f32
}

/// The symbol's side (m) for a slot of `size` metres.
pub fn side_m(size: (f32, f32)) -> f32 {
    (size.0.min(size.1) * SIDE_FRACTION).clamp(SIDE_MIN_M, SIDE_MAX_M)
}

/// Where one symbol goes: the slot's frame and its symbol id.
pub struct IconSlot {
    pub icon: String,
    pub pos: Vec3,
    pub rot: Quat,
    pub curve_radius: f32,
    pub size: (f32, f32),
}

struct Icon {
    chain: Chain,
    extent: (u32, u32),
    ready: bool,
}

#[derive(Default)]
pub struct PlaceholderIcons {
    map: HashMap<String, Option<Icon>>,
    drawing: Vec<String>,
}

impl PlaceholderIcons {
    /// Draws the symbols that are wanted and not drawn yet (all of them again when `redraw`: a
    /// debug capture needs every image acquired in the frame).
    pub fn sync(&mut self, f: &Factory, vkc: &VkContext, ui: &mut UiGfx, format: vk::Format, wanted: &[String], redraw: bool) -> Result<()> {
        for id in wanted {
            if self.drawing.contains(id) {
                continue;
            }
            match self.map.get_mut(id) {
                Some(Some(icon)) if redraw => {
                    icon.chain.acquire()?;
                    if let Err(e) = Self::render(ui, &mut icon.chain, id) {
                        let _ = icon.chain.release();
                        log::warn!("[placeholder] symbol {id}: {e:#}");
                    } else {
                        self.drawing.push(id.clone());
                    }
                }
                Some(_) => {}
                None => {
                    let icon = match Self::create(f, vkc, ui, format, id) {
                        Ok(i) => Some(i),
                        Err(e) => {
                            log::warn!("[placeholder] symbol {id}: {e:#}");
                            None
                        }
                    };
                    if icon.is_some() {
                        self.drawing.push(id.clone());
                    }
                    self.map.insert(id.clone(), icon);
                }
            }
        }
        Ok(())
    }

    fn display_list(id: &str) -> DisplayList {
        let mut dl = DisplayList::new([LOGICAL, LOGICAL], SCALE);
        let tint = (id == EMBER_ICON).then_some(AMBER);
        dl.prims.push(Primitive::Image(Image { id: id.to_owned(), rect: Rect::new(8.0, 8.0, LOGICAL - 16.0, LOGICAL - 16.0), tint }));
        dl
    }

    /// Renders into an acquired chain.
    fn render(ui: &mut UiGfx, chain: &mut Chain, id: &str) -> Result<()> {
        let dl = Self::display_list(id);
        let extent = Renderer::scaled_target_size(dl.size, SCALE, BORDER);
        ui.renderer.set_next_raster(SCALE, BORDER);
        let view = glass_view(Vec3::ZERO, Quat::IDENTITY, (0.1, 0.1), Vec3::Z);
        ui.render(&dl, chain.image(), chain.view(), extent, view, false)?;
        Ok(())
    }

    fn create(f: &Factory, vkc: &VkContext, ui: &mut UiGfx, format: vk::Format, id: &str) -> Result<Icon> {
        let extent = Renderer::scaled_target_size([LOGICAL, LOGICAL], SCALE, BORDER);
        let mut chain = Chain::new(f, vkc, format, vk::Extent2D { width: extent.0, height: extent.1 }, 1, true)?;
        chain.acquire()?;
        if let Err(e) = Self::render(ui, &mut chain, id) {
            let _ = chain.release();
            chain.destroy(&vkc.device);
            return Err(e);
        }
        Ok(Icon { chain, extent, ready: false })
    }

    /// After the frame: release what was drawn.
    pub fn release(&mut self) -> Result<()> {
        for id in std::mem::take(&mut self.drawing) {
            if let Some(Some(i)) = self.map.get_mut(&id) {
                i.chain.release()?;
                i.ready = true;
            }
        }
        Ok(())
    }

    /// One quad per slot whose symbol is drawn, breathing at time `t`.
    pub fn layers<'a>(&'a self, slots: &[IconSlot], t: f64, out: &mut Vec<Layer<'a>>) {
        let k = breath(t);
        for s in slots {
            let Some(Some(i)) = self.map.get(&s.icon) else { continue };
            if !(i.ready || i.chain.acquired.is_some()) {
                continue;
            }
            let side = side_m(s.size) * k;
            let grow = (i.extent.0 as f32 / (i.extent.0 - 2 * BORDER) as f32, i.extent.1 as f32 / (i.extent.1 - 2 * BORDER) as f32);
            out.push(Layer::Panel {
                chain: &i.chain,
                used: i.extent,
                pos: s.pos - s.rot * Vec3::Z * BEHIND_M,
                rot: s.rot,
                size: (side * grow.0, side * grow.1),
                radius: s.curve_radius,
                family: 0,
                popup: false,
            });
        }
    }

    pub fn destroy(self, d: &ash::Device) {
        for (_, i) in self.map {
            if let Some(i) = i {
                i.chain.destroy(d);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breathing_is_gentle_and_periodic() {
        assert!((breath(0.0) - BREATH_MIN).abs() < 1e-6);
        assert!((breath(BREATH_SECS / 2.0) - 1.0).abs() < 1e-6);
        assert!((breath(BREATH_SECS) - BREATH_MIN).abs() < 1e-5);
        assert!((0..100).all(|i| (BREATH_MIN..=1.0).contains(&breath(i as f64 * 0.07))));
    }

    #[test]
    fn symbol_size_follows_the_slot() {
        assert_eq!(side_m((0.1, 0.1)), SIDE_MIN_M);
        assert_eq!(side_m((3.0, 2.0)), SIDE_MAX_M);
        assert!((side_m((1.0, 0.5)) - 0.14).abs() < 1e-6);
    }
}
