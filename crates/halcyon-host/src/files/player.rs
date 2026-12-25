//! An audio or video file that is open and plays: the sound ([`Player`]), for a video the picture
//! ([`Film`]), and the time that both keep ([`Clock`]). The sound leads. What the user wants, what
//! the bar shows and what it says when something is wrong are in here; how it looks is in
//! [`super::look::player`], and [`super::Files`] sees to it that only one plays at a time.
//!
//! A sound file is over at its end. A film starts over, with its sound: both are put back to the
//! start and begin together again, so that they can't drift apart. Until then its last frame stays.

use std::path::{Path, PathBuf};

use super::look::Kind;
use super::look::player::{Card, Strip, Touch};
use crate::film::{Clock, Film, LARGEST, ROUND, Scrub, Shown, Stores};
use crate::sound::player::{Phase, Player};

/// The time and the bar are drawn anew this often, s.
const TICK: f64 = 0.25;

/// A single file of these can be opened into a player.
pub fn plays(kind: Kind, files: &[PathBuf]) -> bool {
    matches!(kind, Kind::Audio | Kind::Video) && files.len() == 1
}

pub struct Show {
    path: PathBuf,
    sound: Player,
    /// Its phase, as it was last asked for.
    phase: Phase,
    film: Option<Film>,
    /// The film's file has been looked at.
    known: bool,
    /// It has sound, as far as is known.
    sounds: bool,
    size: Option<(u32, u32)>,
    length: Option<f64>,
    clock: Clock,
    /// The user wants it to play.
    wanted: bool,
    /// Until there is enough of the picture.
    waits: bool,
    /// Only without a film.
    over: bool,
    /// When this round of the film began.
    begun: f64,
    scrub: Option<Scrub>,
    trouble: Option<&'static str>,
    /// How the hands light its controls.
    pub touch: Touch,
    #[cfg(test)]
    fixed: bool,
}

impl Show {
    /// It plays as soon as it can.
    pub fn open(path: &Path, kind: Kind, sound: Player, stores: &Stores) -> Self {
        Self::with(path, (kind == Kind::Video).then(|| Film::open(path, stores.clone(), LARGEST)), sound)
    }

    /// With the picture of this file, for a video.
    pub fn with(path: &Path, film: Option<Film>, sound: Player) -> Self {
        let mut s = Self {
            path: path.into(),
            sound,
            phase: Phase::Empty,
            known: film.is_none(),
            sounds: true,
            film,
            size: None,
            length: None,
            clock: Clock::default(),
            wanted: true,
            waits: true,
            over: false,
            begun: f64::NEG_INFINITY,
            scrub: None,
            trouble: None,
            touch: Touch::default(),
            #[cfg(test)]
            fixed: false,
        };
        if s.film.is_some() { s.sound.open_film(path) } else { s.sound.open(path) }
        s
    }

    /// Its file, or a folder it is in, has another path. What plays goes on: that has the file open.
    pub fn now_at(&mut self, from: &Path, to: &Path) {
        if let Some(new) = super::follow::rebased(&self.path, from, to) {
            self.path = new;
        }
    }

    /// There is a picture that moves. While it isn't known yet: probably.
    pub fn is_film(&self) -> bool {
        self.film.is_some()
    }

    /// Of its picture, once it is known.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.size
    }

    pub fn wanted(&self) -> bool {
        self.wanted
    }

    /// Something can be heard, or soon.
    pub fn sounds(&self) -> bool {
        self.wanted && self.sounds && self.trouble.is_none() && !matches!(self.phase, Phase::Failed(_))
    }

    /// Only its sound goes on, as it is.
    pub fn end_film(&mut self) {
        self.film = None;
    }

    /// Slowly to this volume, 0 to 1.
    pub fn fade_to(&mut self, level: f32) {
        self.sound.fade_to(level);
    }

    #[cfg(test)]
    pub fn film(&self) -> Option<&Film> {
        self.film.as_ref()
    }

    /// The volume it goes to, if it can be heard at all.
    #[cfg(test)]
    pub fn loud(&self) -> Option<f32> {
        (self.phase == Phase::Playing).then(|| self.sound.level())
    }

    pub fn broken(&self) -> bool {
        self.trouble.is_some()
    }

    /// A sound file has been looked at, and can be heard.
    pub fn opened(&self) -> bool {
        self.trouble.is_none() && !matches!(self.phase, Phase::Empty | Phase::Opening)
    }

    /// Only without a film: it has come to its end.
    pub fn over(&self) -> bool {
        self.over
    }

    /// From the start.
    pub fn again(&mut self) {
        self.wanted = true;
        self.go_to(0.0);
    }

    /// It can't be played, or there is no moving picture in it.
    pub fn failed(&self) -> bool {
        self.trouble.is_some() || self.film.is_none()
    }

    pub fn length(&self) -> Option<f64> {
        self.length
    }

    /// How much of it has been played, 0 to 1.
    pub fn part(&self) -> f64 {
        self.length.map_or(0.0, |l| (self.clock.at() / l).clamp(0.0, 1.0))
    }

    pub fn pause(&mut self) {
        self.wanted = false;
        self.sound.pause();
    }

    /// Play, or pause. At the end it starts again.
    pub fn toggle(&mut self, stores: &Stores) {
        if self.trouble.is_some() {
            // Perhaps it works now.
            let kind = if self.film.is_some() { Kind::Video } else { Kind::Audio };
            let path = std::mem::take(&mut self.path);
            let sound = std::mem::take(&mut self.sound);
            *self = Self { size: self.size, touch: self.touch, ..Self::open(&path, kind, sound, stores) };
        } else if self.wanted {
            self.pause();
        } else {
            self.wanted = true;
            if self.over {
                self.again();
            }
        }
        self.touch.pressed();
    }

    fn go_to(&mut self, seconds: f64) {
        let to = self.length.map_or(seconds, |l| seconds.min(l)).max(0.0);
        self.clock.set(to);
        self.sound.seek(to);
        if let Some(f) = &mut self.film {
            f.seek(to);
        }
        (self.waits, self.over) = (true, false);
    }

    /// The bar is in a hand, at this part of the whole. The sound waits until it is let go.
    pub fn drag(&mut self, part: f32) {
        if let (Some(l), None) = (self.length, self.trouble) {
            self.scrub.get_or_insert_default().drag(f64::from(part.clamp(0.0, 1.0)) * l);
        }
    }

    pub fn drop_bar(&mut self) {
        if let Some(s) = self.scrub.take() {
            // Back from the end it goes on.
            self.wanted |= self.over;
            self.go_to(s.to());
        }
    }

    /// For each frame, with a time that only goes forward. True: its size has changed.
    pub fn step(&mut self, now: f64) -> bool {
        self.touch.step(now, self.scrub.is_some());
        #[cfg(test)]
        if self.fixed {
            return false;
        }
        let before = (self.size, self.film.is_some());
        self.learn();
        let sound = self.sound.now();
        self.phase = sound.phase;
        if self.film.is_none() {
            self.length = sound.length.map(|l| l.seconds);
            if let Phase::Failed(why) = sound.phase {
                self.trouble = Some(why);
            }
        }
        let silent = !self.sounds || matches!(sound.phase, Phase::Failed(_) | Phase::Finished);
        if let Some(to) = self.scrub.as_mut().and_then(|s| s.due(now, self.film.as_ref().is_some_and(Film::settled)))
            && let Some(f) = &mut self.film
        {
            f.seek(to);
        }
        if self.waits {
            // Both begin together.
            let opening = self.sounds && sound.phase == Phase::Opening;
            self.waits = opening || !self.known || self.film.as_ref().is_some_and(|f| !f.gathered());
        } else if self.film.as_ref().is_some_and(|f| f.late(self.clock.at())) {
            self.waits = true;
        }
        let runs = self.wanted && !self.waits && self.scrub.is_none() && self.trouble.is_none() && !self.over;
        match sound.phase {
            Phase::Paused if runs && self.sounds => self.sound.play(),
            Phase::Playing if !runs => self.sound.pause(),
            _ => {}
        }
        if self.film.is_none() {
            // Nothing has to be in step with it.
            self.clock.set(sound.position);
            self.over = sound.phase == Phase::Finished;
        } else if runs {
            let heard = (!silent).then(|| sound.position - self.sound.delay());
            self.clock.go(now, heard);
            if silent && self.film.as_ref().is_some_and(Film::over) && now - self.begun >= ROUND {
                self.go_to(0.0);
                self.begun = now;
            }
        } else {
            self.clock.rest();
        }
        self.wanted &= !self.over;
        let at = self.scrub.as_ref().map_or(self.clock.at(), Scrub::to);
        if let Some(f) = &mut self.film {
            f.pick(at);
        }
        before != (self.size, self.film.is_some())
    }

    /// What is new about the film's file.
    fn learn(&mut self) {
        let Some(f) = &self.film else { return };
        if let Some(t) = f.trouble() {
            (self.trouble, self.known) = (Some(t.why()), true);
        }
        if !self.known && let Some(facts) = f.facts() {
            (self.known, self.sounds, self.size) = (true, facts.sound, facts.size);
            self.length = facts.seconds;
            if facts.size.is_none() {
                // Only sound, in a file for videos.
                self.film = None;
            } else if !facts.sound {
                self.sound.stop();
            }
        }
    }

    pub fn shown(&self) -> Option<Shown> {
        self.film.as_ref()?.shown()
    }

    /// As if the file were there and this long: nothing is asked of the disk any more.
    #[cfg(test)]
    pub fn pretend(&mut self, seconds: f64) {
        self.sound.stop();
        (self.known, self.sounds, self.trouble, self.length, self.fixed) = (true, false, None, Some(seconds), true);
    }

    /// Time so far.
    #[cfg(test)]
    pub fn at(&self) -> f64 {
        self.clock.at()
    }

    /// What its controls show.
    pub fn strip(&self, card: Card) -> Strip {
        let length = self.length;
        let at = self.scrub.as_ref().map_or(self.clock.at(), Scrub::to);
        let at = match length {
            Some(l) if self.over => l,
            Some(l) => at.min(l),
            None => at,
        }
        .max(0.0);
        // In steps, unless a hand moves it.
        let shown = if self.scrub.is_some() || self.over { at } else { (at / TICK).floor() * TICK };
        let message = self.trouble.map(|t| (t, true)).or(match self.phase {
            // The picture goes on.
            Phase::Failed(why) if self.sounds => Some((why, false)),
            _ => None,
        });
        Strip {
            card,
            plays: self.wanted,
            over: self.over,
            at: shown,
            length,
            held: self.scrub.is_some(),
            light: self.touch.light(),
            message: message.map(|(t, bad)| (t.into(), bad)),
        }
    }
}

#[cfg(test)]
mod tests;
