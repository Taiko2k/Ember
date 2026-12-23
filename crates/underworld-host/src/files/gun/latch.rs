//! How the gun stays in a hand: one grip takes it, and it is held without the button until the next
//! grip lets go of it.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Latch {
    /// In no hand.
    #[default]
    Open,
    /// The grip that took it is still down. Its release does nothing.
    Taking,
    Locked,
    /// Gripped again: it goes with that release, so that it can be placed, or put behind the shoulder.
    Leaving,
}

impl Latch {
    pub fn taken(&mut self) {
        *self = Latch::Taking;
    }

    /// The hand that has it grips once more.
    pub fn gripped_again(&mut self) {
        if *self == Latch::Locked {
            *self = Latch::Leaving;
        }
    }

    /// The grip button is up: whether the gun stays in the hand.
    pub fn released(&mut self) -> bool {
        let stays = *self == Latch::Taking;
        *self = if stays { Latch::Locked } else { Latch::Open };
        stays
    }

    /// Letting go of the button now would not let go of the gun.
    pub fn stays(self) -> bool {
        self == Latch::Taking
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_takes_a_second_grip_to_let_go() {
        let mut l = Latch::default();
        for _ in 0..2 {
            l.taken();
            assert!(l.stays() && l.released(), "the first release keeps it");
            assert_eq!(l, Latch::Locked);
            l.gripped_again();
            assert!(!l.stays() && !l.released());
            assert_eq!(l, Latch::Open);
        }
    }

    #[test]
    fn the_other_hand_may_take_it_over() {
        let mut l = Latch::Locked;
        l.taken();
        assert!(l.released());
        let mut l = Latch::Leaving;
        l.taken();
        assert!(l.released(), "also while the first one lets go");
    }
}
