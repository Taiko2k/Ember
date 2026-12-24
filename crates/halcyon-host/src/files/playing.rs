//! The players among the objects: which one plays, what the hands do with their controls, and
//! where their pictures are.

use std::collections::HashMap;
use std::path::Path;

use glam::{Vec2, Vec3};
use halcyon_proto::{DEFAULT_MEDIA_VOLUME, Output, PanelDesc, PanelId, PanelUpdate, Placement};

use super::desk::{After, Did};
use super::look::Look;
use super::look::player::{Button, Card};
use super::player::Show;
use super::{Feel, Files, Object, PANELS, Part, Pose, STRIP, look, proto_pose};
use crate::film::Stores;
use crate::panels::film::Screen;
use crate::sound::player::Player;

/// The strip is this far in front of the front sheet, m.
const LIFT: f32 = 0.002;

pub struct Stage {
    /// Makes the memory for the frames of films.
    pub(super) stores: Stores,
    sound: fn() -> Player,
    volume: u8,
    /// A hand drags the bar of this object.
    bar: Option<(usize, u32)>,
    screens: Vec<Screen>,
}

impl Default for Stage {
    fn default() -> Self {
        #[cfg(test)]
        return Self { stores: crate::film::in_memory(), sound: crate::sound::player::timed, volume: DEFAULT_MEDIA_VOLUME, bar: None, screens: Vec::new() };
        // Until the renderer gives it some, no film can be shown.
        #[cfg(not(test))]
        Self { stores: std::sync::Arc::new(|_| None), sound: Player::new, volume: DEFAULT_MEDIA_VOLUME, bar: None, screens: Vec::new() }
    }
}

impl Object {
    pub(super) fn card(&self) -> Option<Card> {
        let show = self.show.as_ref()?;
        if !show.is_film() {
            return Some(Card::Sound);
        }
        // Until the film is known its thumbnail has the right shape, most of the time.
        let (w, h) = show.size().or(self.small.as_ref().map(|s| s.1)).unwrap_or((16, 9));
        Some(Card::Film(w, h))
    }

    /// The centre of its controls and their half size, m.
    fn strip_at(&self) -> Option<(Vec3, Vec2)> {
        let (at, half) = self.card()?.strip();
        Some((at.extend(self.body.gap + LIFT), half))
    }

    /// What of its controls a hand touches or points at, and how far away.
    pub(super) fn on_strip(&self, at: Pose, limit: f32, eye: Vec3) -> Option<(Part, f32)> {
        let (card, (center, half)) = (self.card()?, self.strip_at()?);
        let (d, on) = self.body.beside(at, center, half, eye).filter(|h| h.0 <= limit)?;
        Some((card.button_at(on).map_or(Part::Blank, Part::Player), d))
    }

    /// For `halcyonctl aim`: 0 is play, others are so many percent of the bar.
    pub(super) fn aim_strip(&self, i: usize) -> Option<Vec3> {
        let (center, _) = self.strip_at()?;
        let button = if i == 0 { Button::Play } else { Button::Bar };
        Some(center + self.card()?.place(button, i as f32 / 100.0).extend(0.0))
    }
}

impl Stage {
    /// The controls of an object as a panel, and its picture.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(&mut self, id: u32, o: &mut Object, eye: Vec3, alpha: f32, lit: &[Option<(u32, Part)>; 2], look: &mut Look, out: &mut Output, opacity: &mut HashMap<PanelId, f32>) {
        let panel = PanelId(id * PANELS + STRIP);
        let (Some(card), Some((center, _))) = (o.card(), o.strip_at()) else {
            if o.strip.take().is_some() {
                out.panels.push(PanelUpdate::Remove { id: panel });
            }
            return;
        };
        let lit = lit.iter().flatten().find_map(|p| if let (at, Part::Player(b)) = p { (*at == id).then_some(*b) } else { None });
        let Some(show) = &mut o.show else { return };
        show.touch.lit = lit;
        let new = show.strip(card);
        let rot = o.body.shown_rot(eye);
        let placement = Placement::Stage(proto_pose(o.body.place(center, eye), rot));
        if alpha < 1.0 {
            opacity.insert(panel, alpha);
        }
        out.panels.push(if o.strip.as_ref() == Some(&new) {
            PanelUpdate::Place { id: panel, placement }
        } else {
            let display = look.strip(&new);
            PanelUpdate::Set { id: panel, desc: PanelDesc { width_m: look::width_m(&display), placement, display, interactive: false, accepts: Vec::new() } }
        });
        if let Some(shown) = show.shown() {
            let (at, size_m) = card.film();
            self.screens.push(Screen { on: (super::MODULE, PanelId(id * PANELS + 1)), shown, pos: o.body.place(at, eye), rot, size_m, radius: 0.0, opacity: alpha });
        }
        o.strip = Some(new);
    }
}

impl Files {
    pub fn set_media_volume(&mut self, percent: u8) {
        if self.stage.volume == percent {
            return;
        }
        self.stage.volume = percent;
        let level = f32::from(percent) / 100.0;
        for show in self.objects.values_mut().filter_map(|object| object.show.as_mut()) {
            show.fade_to(level);
        }
        self.browser.set_media_volume(level);
    }

    /// Where the frames of films go.
    pub fn films(&mut self, stores: Stores) {
        self.stage.stores = stores;
    }

    /// The moving pictures of this frame, after [`Self::sync`].
    pub fn take_screens(&mut self) -> Vec<Screen> {
        std::mem::take(&mut self.stage.screens)
    }

    /// Opens the player of an object that a hand holds, or closes it.
    pub(super) fn toggle_player(&mut self, hand: usize, id: u32) {
        // Not while it only passes through.
        let Some(o) = self.objects.get_mut(&id).filter(|o| o.body.real()) else { return };
        let [path] = o.files.as_slice() else { return };
        o.expanded = !o.expanded;
        o.show = o.expanded.then(|| {
            let mut sound = (self.stage.sound)();
            sound.fade_to(f32::from(self.stage.volume) / 100.0);
            Box::new(Show::open(path, o.about.kind, sound, &self.stage.stores))
        });
        if o.expanded {
            let path = path.clone();
            if o.about.kind == look::Kind::Audio && o.full.is_none() {
                self.desk.run(After::Cover { object: id, path: path.clone() }, move || Did::Cover(crate::film::cover(&path)));
            }
            self.pause_others(id);
        }
        self.reshape(id);
        log::info!("[files] player of object {id} {}", if self.objects[&id].expanded { "opened" } else { "closed" });
        self.feel.push(Feel::Click(hand));
    }

    pub(super) fn cover_found(&mut self, id: u32, path: &Path, found: Option<(Vec<u8>, (u32, u32))>) {
        if let (Some(o), Some((png, size))) = (self.objects.get_mut(&id).filter(|o| o.full.is_none() && o.files.first().is_some_and(|f| f == path)), found) {
            o.full = Some((self.icons.add_cover(png), size));
            o.reshape();
        }
    }

    pub(super) fn toggle_play(&mut self, hand: usize, id: u32) {
        let Some(show) = self.objects.get_mut(&id).and_then(|o| o.show.as_mut()) else { return };
        show.toggle(&self.stage.stores);
        let plays = show.wanted();
        if plays {
            self.pause_others(id);
        }
        log::info!("[files] player of object {id} {}", if plays { "plays" } else { "pauses" });
        self.feel.push(Feel::Click(hand));
    }

    /// Only one plays at a time.
    fn pause_others(&mut self, id: u32) {
        self.objects.iter_mut().filter(|(other, _)| **other != id).filter_map(|(_, o)| o.show.as_mut()).for_each(|s| s.pause());
    }

    /// The dashboard is out of sight, and with it their controls.
    pub fn pause_all(&mut self) {
        self.objects.values_mut().filter_map(|o| o.show.as_mut()).for_each(|s| s.pause());
        self.stop_preview_film();
    }

    pub(super) fn press_player(&mut self, hand: usize, id: u32, button: Button) {
        match button {
            Button::Play => self.toggle_play(hand, id),
            // The first hand keeps it.
            Button::Bar if self.stage.bar.is_none() => {
                self.stage.bar = Some((hand, id));
                self.feel.push(Feel::Click(hand));
            }
            Button::Bar => {}
        }
    }

    /// The bar follows the laser of the hand that pressed it, also beside the object. How far away
    /// that is; None if this hand drags no bar.
    pub(super) fn drag_bar(&mut self, hand: usize, at: Pose) -> Option<f32> {
        let (_, id) = self.stage.bar.filter(|b| b.0 == hand)?;
        let Some(o) = self.objects.get_mut(&id).filter(|o| o.body.real()) else {
            self.stage.bar = None;
            return None;
        };
        let (Some(card), Some((center, _))) = (o.card(), o.strip_at()) else {
            self.stage.bar = None;
            return None;
        };
        (self.on_part[hand], self.over[hand]) = (Some((id, Part::Player(Button::Bar))), Some(id));
        // Off to the side it stays where it was.
        let (distance, on) = o.body.beside(at, center, Vec2::INFINITY, self.eye).unwrap_or((at.0.distance(o.body.pos), Vec2::NAN));
        if on.is_finite() && let Some(show) = &mut o.show {
            show.drag(card.part_at(on));
        }
        Some(distance)
    }

    /// The object whose bar this hand drags.
    pub(super) fn bar_of(&self, hand: usize) -> Option<u32> {
        self.stage.bar.filter(|b| b.0 == hand).map(|b| b.1)
    }

    /// The trigger of this hand went up.
    pub fn release_bar(&mut self, hand: usize) {
        let Some((_, id)) = self.stage.bar.take_if(|b| b.0 == hand) else { return };
        let Some(show) = self.objects.get_mut(&id).and_then(|o| o.show.as_mut()) else { return };
        show.drop_bar();
        if show.wanted() {
            self.pause_others(id);
        }
    }

    /// For each frame, also while nothing can be pointed at.
    pub(super) fn play(&mut self, now: f64) {
        for o in self.objects.values_mut() {
            if !o.expanded {
                o.show = None;
            }
            // Dismissed, in the trash, thrown away: silent at once, and gone when it has faded.
            if !o.body.real() && let Some(s) = &mut o.show {
                s.pause();
            }
            if o.show.as_mut().is_some_and(|s| s.step(now)) {
                o.reshape();
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
