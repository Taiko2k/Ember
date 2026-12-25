//! B / Y gesture recogniser (PLAN 4). Small and separate: it sees only press/release of B/Y per
//! hand, whether the laser is on a window at press time, and the clock; it emits [`Action`]s.
//! The app turns them into bridge calls (right click), the play-space grab, and the voice hook
//! (dictation / agent; crates/halcyon-voice, not wired yet).
//!
//! Right hand (B):
//! - tap: right click, fired [`DOUBLE_TAP`] after release once no second tap followed;
//! - hold (longer than [`HOLD`]): dictate start / stop on release;
//! - double-tap and hold: talk to the active agent, start / stop on release (only while the
//!   dashboard is open: otherwise the hold is ignored, see [`Recogniser::set_agent_enabled`]);
//! - a quick double tap is an action of its own: it chooses the agent whose orb is under the laser,
//!   and counts as one right click anywhere else.
//!
//! Left hand (Y):
//! - on a window: right button down on press, up on release (immediate);
//! - elsewhere, double-tap and hold: play-space grab, start on the second press, end on release.

use crate::input::hints::{Button, Hints, Way};
use std::time::{Duration, Instant};

/// Max gap between release and the second press of a double tap.
pub const DOUBLE_TAP: Duration = Duration::from_millis(350);
/// A press held longer than this is a hold.
pub const HOLD: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Immediate right button down / up (left hand on a window).
    RightDown,
    RightUp,
    /// Two quick taps (right hand): one right click, unless the laser is on an orb.
    DoubleTap,
    /// A whole right click (down + up) at the point aimed at when the tap started.
    RightClick,
    DictateStart,
    DictateStop,
    AgentStart,
    AgentStop,
    GrabStart,
    GrabEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum St {
    Idle,
    Pressed1(Instant),
    Released1(Instant),
    Pressed2(Instant),
    Dictating,
    Agent,
    /// A double-tap-and-hold while the agent gesture is off: nothing until release.
    Ignored,
    RightHeld,
    Grabbing,
}

/// One hand's recogniser.
#[derive(Debug, Clone, Copy)]
pub struct Recogniser {
    right_hand: bool,
    agent_enabled: bool,
    st: St,
}

impl Recogniser {
    /// `hand`: 0 = left (Y), 1 = right (B).
    pub fn new(hand: usize) -> Self {
        Self { right_hand: hand == 1, agent_enabled: true, st: St::Idle }
    }

    /// Whether double-tap-and-hold starts the agent (the app turns it off while the dashboard
    /// is closed). Only affects holds that complete while it is off; a running agent recording
    /// still stops on release.
    pub fn set_agent_enabled(&mut self, enabled: bool) {
        self.agent_enabled = enabled;
    }

    pub fn press(&mut self, now: Instant, on_window: bool, out: &mut Vec<Action>) {
        self.st = match (self.right_hand, self.st) {
            (true, St::Released1(t)) if now.duration_since(t) <= DOUBLE_TAP => St::Pressed2(now),
            (true, St::Released1(_)) => {
                out.push(Action::RightClick);
                St::Pressed1(now)
            }
            (true, St::Idle) => St::Pressed1(now),
            (false, St::Idle) if on_window => {
                out.push(Action::RightDown);
                St::RightHeld
            }
            (false, St::Released1(t)) if now.duration_since(t) <= DOUBLE_TAP => {
                out.push(Action::GrabStart);
                St::Grabbing
            }
            (false, St::Idle | St::Released1(_)) => St::Pressed1(now),
            (_, s) => s,
        };
    }

    pub fn release(&mut self, now: Instant, out: &mut Vec<Action>) {
        self.st = match self.st {
            St::Pressed1(_) => St::Released1(now),
            St::Pressed2(_) => {
                out.push(Action::DoubleTap);
                St::Idle
            }
            St::Dictating => {
                out.push(Action::DictateStop);
                St::Idle
            }
            St::Agent => {
                out.push(Action::AgentStop);
                St::Idle
            }
            St::RightHeld => {
                out.push(Action::RightUp);
                St::Idle
            }
            St::Grabbing => {
                out.push(Action::GrabEnd);
                St::Idle
            }
            St::Ignored => St::Idle,
            s => s,
        };
    }

    /// Every frame: holds and deferred taps.
    pub fn update(&mut self, now: Instant, out: &mut Vec<Action>) {
        self.st = match self.st {
            St::Pressed1(t) if self.right_hand && now.duration_since(t) > HOLD => {
                out.push(Action::DictateStart);
                St::Dictating
            }
            St::Pressed2(t) if now.duration_since(t) > HOLD => {
                if self.agent_enabled {
                    out.push(Action::AgentStart);
                    St::Agent
                } else {
                    St::Ignored
                }
            }
            St::Released1(t) if now.duration_since(t) > DOUBLE_TAP => {
                if self.right_hand {
                    out.push(Action::RightClick);
                }
                St::Idle
            }
            s => s,
        };
    }

    /// Ends whatever is held (overlay hidden, focus lost, exit).
    pub fn cancel(&mut self, out: &mut Vec<Action>) {
        match self.st {
            St::Dictating => out.push(Action::DictateStop),
            St::Agent => out.push(Action::AgentStop),
            St::RightHeld => out.push(Action::RightUp),
            St::Grabbing => out.push(Action::GrabEnd),
            _ => {}
        }
        self.st = St::Idle;
    }

    #[cfg(test)]
    pub fn grabbing(&self) -> bool {
        self.st == St::Grabbing
    }

    pub fn right_held(&self) -> bool {
        self.st == St::RightHeld
    }
}

/// The left Y anywhere else than on a window or a panel. `moving`: the hand does it now.
pub fn space_hints(hand: usize, moving: bool, out: &mut Hints) {
    if moving {
        out.release(Button::B, "Stop moving");
    } else if hand == 0 {
        out.add(Button::B, Way::DoubleHold, "Move space");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(t0: Instant, m: u64) -> Instant {
        t0 + Duration::from_millis(m)
    }

    #[test]
    fn right_b_tap_hold_and_double_tap_hold() {
        let t0 = Instant::now();
        let mut out = Vec::new();
        let mut r = Recogniser::new(1);
        // tap: right click only after the double-tap window
        r.press(t0, true, &mut out);
        r.release(ms(t0, 100), &mut out);
        r.update(ms(t0, 300), &mut out);
        assert!(out.is_empty());
        r.update(ms(t0, 460), &mut out);
        assert_eq!(out, [Action::RightClick]);
        out.clear();
        // hold: dictation
        r.press(ms(t0, 1000), true, &mut out);
        r.update(ms(t0, 1350), &mut out);
        r.release(ms(t0, 3000), &mut out);
        assert_eq!(out, [Action::DictateStart, Action::DictateStop]);
        out.clear();
        // double tap and hold: agent
        r.press(ms(t0, 4000), false, &mut out);
        r.release(ms(t0, 4080), &mut out);
        r.press(ms(t0, 4200), false, &mut out);
        r.update(ms(t0, 4600), &mut out);
        r.release(ms(t0, 6000), &mut out);
        r.update(ms(t0, 7000), &mut out);
        assert_eq!(out, [Action::AgentStart, Action::AgentStop]);
    }

    #[test]
    fn agent_hold_is_ignored_while_disabled_and_dictation_still_works() {
        let t0 = Instant::now();
        let mut out = Vec::new();
        let mut r = Recogniser::new(1);
        r.set_agent_enabled(false);
        // Double tap and hold: nothing at all, not even a right click.
        r.press(t0, false, &mut out);
        r.release(ms(t0, 80), &mut out);
        r.press(ms(t0, 200), false, &mut out);
        r.update(ms(t0, 600), &mut out);
        r.release(ms(t0, 2000), &mut out);
        r.update(ms(t0, 3000), &mut out);
        assert!(out.is_empty(), "{out:?}");
        // A single hold still dictates; a quick double tap is still one right click.
        r.press(ms(t0, 4000), false, &mut out);
        r.update(ms(t0, 4400), &mut out);
        r.release(ms(t0, 5000), &mut out);
        r.press(ms(t0, 6000), false, &mut out);
        r.release(ms(t0, 6080), &mut out);
        r.press(ms(t0, 6200), false, &mut out);
        r.release(ms(t0, 6280), &mut out);
        assert_eq!(out, [Action::DictateStart, Action::DictateStop, Action::DoubleTap]);
        out.clear();
        // Enabled again (dashboard opened): the agent gesture works.
        r.set_agent_enabled(true);
        r.press(ms(t0, 8000), false, &mut out);
        r.release(ms(t0, 8080), &mut out);
        r.press(ms(t0, 8200), false, &mut out);
        r.update(ms(t0, 8600), &mut out);
        r.release(ms(t0, 9000), &mut out);
        assert_eq!(out, [Action::AgentStart, Action::AgentStop]);
    }

    #[test]
    fn left_y_right_button_on_window_and_grab_elsewhere() {
        let t0 = Instant::now();
        let mut out = Vec::new();
        let mut l = Recogniser::new(0);
        l.press(t0, true, &mut out);
        l.release(ms(t0, 900), &mut out);
        assert_eq!(out, [Action::RightDown, Action::RightUp]);
        out.clear();
        l.press(ms(t0, 2000), false, &mut out);
        l.release(ms(t0, 2080), &mut out);
        l.press(ms(t0, 2300), false, &mut out);
        assert!(l.grabbing());
        l.release(ms(t0, 5000), &mut out);
        assert_eq!(out, [Action::GrabStart, Action::GrabEnd]);
        out.clear();
        // slow second tap: no grab, no hold action on the left hand
        l.press(ms(t0, 6000), false, &mut out);
        l.release(ms(t0, 6050), &mut out);
        l.update(ms(t0, 6500), &mut out);
        l.press(ms(t0, 6600), false, &mut out);
        l.update(ms(t0, 7500), &mut out);
        assert!(out.is_empty() && !l.grabbing());
    }
}
