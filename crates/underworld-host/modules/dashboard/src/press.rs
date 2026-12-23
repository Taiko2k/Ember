//! Long press on a dock item (TODO: dock icon menu). Pure timing state, no UI, so it is
//! tested natively.
//!
//! A primary press on an item starts a hold. If the pointer stays on that item for
//! [`LONG_PRESS_NS`] the hold fires once (the dashboard opens the item's menu) and the release
//! that follows is not a click. Moving off the item before then cancels the hold and the
//! release behaves like any other (underworld-ui decides whether it is a click). A press that only
//! dismisses an open menu is swallowed the same way.

use underworld_proto::Hand;

/// How long the trigger must stay down on a dock item to open its menu.
pub const LONG_PRESS_NS: u64 = 500_000_000;

#[derive(Debug, Clone, PartialEq, Default)]
enum Phase {
    #[default]
    Idle,
    /// Down on an item since `since` (ns), not fired yet.
    Holding { item: String, since: u64 },
    /// Fired, or a press that only dismissed a menu: its release is not a click.
    Swallow,
}

#[derive(Debug, Clone, Default)]
pub struct LongPress {
    phase: Phase,
    hand: Option<Hand>,
}

impl LongPress {
    /// A primary press by `hand`; `item` is the dock item under the pointer, if any.
    pub fn press(&mut self, hand: Hand, item: Option<String>, now: u64) {
        self.hand = Some(hand);
        self.phase = match item {
            Some(item) => Phase::Holding { item, since: now },
            None => Phase::Idle,
        };
    }

    /// A press whose release must not click (it dismissed a menu).
    pub fn swallow(&mut self, hand: Hand) {
        self.hand = Some(hand);
        self.phase = Phase::Swallow;
    }

    /// The pointer is now over `item` (None: over something else or off the dock).
    pub fn hover(&mut self, item: Option<&str>) {
        if let Phase::Holding { item: held, .. } = &self.phase
            && item != Some(held.as_str())
        {
            self.phase = Phase::Idle;
        }
    }

    /// The item whose hold just reached [`LONG_PRESS_NS`] (once per press).
    pub fn due(&mut self, now: u64) -> Option<(String, Hand)> {
        let Phase::Holding { item, since } = &self.phase else { return None };
        if now.saturating_sub(*since) < LONG_PRESS_NS {
            return None;
        }
        let item = item.clone();
        self.phase = Phase::Swallow;
        Some((item, self.hand?))
    }

    /// The hold fired but nothing was shown for it: let its release click after all.
    pub fn unfire(&mut self) {
        self.phase = Phase::Idle;
    }

    /// Release by `hand`. False: the release must not click.
    pub fn release(&mut self, hand: Hand) -> bool {
        if self.hand != Some(hand) {
            return true;
        }
        let click = self.phase != Phase::Swallow;
        self.reset();
        click
    }

    pub fn reset(&mut self) {
        self.phase = Phase::Idle;
        self.hand = None;
    }

    pub fn holding(&self) -> bool {
        matches!(self.phase, Phase::Holding { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    #[test]
    fn short_press_clicks() {
        let mut p = LongPress::default();
        p.press(Hand::Right, Some("win:7".into()), 0);
        assert_eq!(p.due(LONG_PRESS_NS - 1), None);
        assert!(p.release(Hand::Right), "short press is a click");
        assert!(!p.holding());
    }

    #[test]
    fn hold_fires_once_and_swallows_the_release() {
        let mut p = LongPress::default();
        p.press(Hand::Left, Some("win:7".into()), 100 * MS);
        p.hover(Some("win:7"));
        assert_eq!(p.due(100 * MS + LONG_PRESS_NS - 1), None);
        assert_eq!(p.due(100 * MS + LONG_PRESS_NS), Some(("win:7".into(), Hand::Left)));
        assert_eq!(p.due(100 * MS + 2 * LONG_PRESS_NS), None, "fires once");
        assert!(!p.release(Hand::Left), "no click after the menu opened");
        // The next press starts fresh.
        p.press(Hand::Left, Some("win:7".into()), 2_000 * MS);
        assert!(p.release(Hand::Left));
    }

    #[test]
    fn moving_off_cancels_and_coming_back_does_not_restart() {
        let mut p = LongPress::default();
        p.press(Hand::Right, Some("win:7".into()), 0);
        p.hover(None);
        assert!(!p.holding());
        p.hover(Some("win:7"));
        assert_eq!(p.due(LONG_PRESS_NS * 2), None);
        assert!(p.release(Hand::Right), "release is an ordinary release again");
        p.press(Hand::Right, Some("win:7".into()), 0);
        p.hover(Some("app:other"));
        assert_eq!(p.due(LONG_PRESS_NS), None, "another item cancels too");
    }

    #[test]
    fn press_off_items_never_fires_and_unfire_lets_the_click_through() {
        let mut p = LongPress::default();
        p.press(Hand::Right, None, 0);
        assert_eq!(p.due(LONG_PRESS_NS), None);
        assert!(p.release(Hand::Right));
        p.press(Hand::Right, Some("app:x".into()), 0);
        assert!(p.due(LONG_PRESS_NS).is_some());
        p.unfire();
        assert!(p.release(Hand::Right), "nothing opened: the release still clicks");
    }

    #[test]
    fn swallowed_press_and_other_hand() {
        let mut p = LongPress::default();
        p.swallow(Hand::Right);
        assert!(p.release(Hand::Left), "another hand's release is not ours");
        assert!(!p.release(Hand::Right));
        assert!(p.release(Hand::Right), "only once");
    }
}
