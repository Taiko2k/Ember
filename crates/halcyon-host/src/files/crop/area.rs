//! The part of a picture that is kept, in the picture's own pixels as it is seen (upright), and how
//! dragging changes it. Only numbers: no drawing, no files.

/// The kept part has at least this many px a side, if the picture has.
pub const LEAST: u32 = 8;

/// What is dragged: -1 is the left or upper edge, 1 the right or lower one, 0 neither. Both 0 is
/// the inside, which moves all of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handle {
    pub x: i8,
    pub y: i8,
}

impl Handle {
    pub const INSIDE: Self = Self { x: 0, y: 0 };
    /// Corners first, then edges.
    pub const ALL: [Self; 8] = [
        Self { x: -1, y: -1 },
        Self { x: 1, y: -1 },
        Self { x: 1, y: 1 },
        Self { x: -1, y: 1 },
        Self { x: 0, y: -1 },
        Self { x: 1, y: 0 },
        Self { x: 0, y: 1 },
        Self { x: -1, y: 0 },
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// One side of a free drag: from `a` to `b` of `size`, with one of the ends pulled to `to`. It stops
/// before the other end, which stays.
fn stretch([a, b]: [u32; 2], which: i8, to: f64, size: u32) -> [u32; 2] {
    let least = LEAST.min(size);
    // A float beyond the range ends at the limit; not a number is 0.
    let to = to.round() as u32;
    match which {
        -1 => [to.min(b.saturating_sub(least)), b],
        1 => [a, to.clamp((a + least).min(size), size)],
        _ => [a, b],
    }
}

/// So long, as near to this middle as it can be.
fn centered(middle: f64, long: u32, size: u32) -> u32 {
    ((middle - f64::from(long) * 0.5).round() as u32).min(size - long)
}

impl Area {
    pub fn all([w, h]: [u32; 2]) -> Self {
        Self { x: 0, y: 0, w, h }
    }

    pub fn within(&self, [w, h]: [u32; 2]) -> bool {
        let fits = |at: u32, long: u32, size: u32| long > 0 && at.checked_add(long).is_some_and(|end| end <= size);
        fits(self.x, self.w, w) && fits(self.y, self.h, h)
    }

    /// Where a handle is; of the inside it is the upper left corner.
    pub fn at(&self, handle: Handle) -> [f64; 2] {
        let one = |from: u32, long: u32, which: i8, middle: f64| {
            f64::from(from) + f64::from(long) * match which {
                -1 => 0.0,
                1 => 1.0,
                _ => middle,
            }
        };
        let middle = if handle == Handle::INSIDE { 0.0 } else { 0.5 };
        [one(self.x, self.w, handle.x, middle), one(self.y, self.h, handle.y, middle)]
    }

    /// The handle is pulled to this place, which may be outside of the picture. `ratio`: width to
    /// height that is kept.
    pub fn pull(self, handle: Handle, to: [f64; 2], size: [u32; 2], ratio: Option<[u32; 2]>) -> Self {
        if handle == Handle::INSIDE {
            let one = |to: f64, long: u32, size: u32| (to.round() as u32).min(size - long);
            return Self { x: one(to[0], self.w, size[0]), y: one(to[1], self.h, size[1]), ..self };
        }
        let Some(ratio) = ratio else {
            let [left, right] = stretch([self.x, self.x + self.w], handle.x, to[0], size[0]);
            let [top, bottom] = stretch([self.y, self.y + self.h], handle.y, to[1], size[1]);
            return Self { x: left, y: top, w: right - left, h: bottom - top };
        };
        let ratio = f64::from(ratio[0]) / f64::from(ratio[1]);
        // The other side, or the middle, stays; there is so much room from there.
        let room = |at: u32, long: u32, which: i8, size: u32| match which {
            -1 => at + long,
            1 => size - at,
            _ => size,
        };
        let room = [room(self.x, self.w, handle.x, size[0]), room(self.y, self.h, handle.y, size[1])];
        let long = |i: usize, from: u32, long: u32, which: i8| if which < 0 { f64::from(from + long) - to[i] } else { to[i] - f64::from(from) }.max(0.0);
        let (w, h) = (long(0, self.x, self.w, handle.x), long(1, self.y, self.h, handle.y));
        let high = match (handle.x, handle.y) {
            (0, _) => h,
            (_, 0) => w / ratio,
            // The point on the diagonal that is closest.
            _ => (w * ratio + h) / (ratio * ratio + 1.0),
        };
        let [w, h] = shaped(high, ratio, room);
        let place = |from: u32, long: u32, new: u32, which: i8, size: u32| match which {
            -1 => from + long - new,
            1 => from,
            _ => centered(f64::from(from) + f64::from(long) * 0.5, new, size),
        };
        Self { x: place(self.x, self.w, w, handle.x, size[0]), y: place(self.y, self.h, h, handle.y, size[1]), w, h }
    }

    /// As much of the picture in another shape, around the same middle, as far as that fits.
    pub fn reshaped(self, size: [u32; 2], ratio: [u32; 2]) -> Self {
        let ratio = f64::from(ratio[0]) / f64::from(ratio[1]);
        let high = (f64::from(self.w) * f64::from(self.h) / ratio).sqrt();
        let [w, h] = shaped(high, ratio, size);
        let middle = |from: u32, long: u32| f64::from(from) + f64::from(long) * 0.5;
        Self { x: centered(middle(self.x, self.w), w, size[0]), y: centered(middle(self.y, self.h), h, size[1]), w, h }
    }

    /// The same part when the picture, of this size until now, is turned.
    pub fn turned(self, size: [u32; 2], turn: Turn) -> Self {
        self.stored(size, turn.back())
    }

    /// The same part of the picture as it is stored, for the size as it is seen.
    pub fn stored(self, [w, h]: [u32; 2], turn: Turn) -> Self {
        let Self { x, y, w: aw, h: ah } = self;
        let (right, below) = (w - x - aw, h - y - ah);
        let (x, y) = match turn.exif() {
            2 => (right, y),
            3 => (right, below),
            4 => (x, below),
            5 => (y, x),
            6 => (y, right),
            7 => (below, right),
            8 => (below, x),
            _ => (x, y),
        };
        if turn.swaps() { Self { x, y, w: ah, h: aw } } else { Self { x, y, w: aw, h: ah } }
    }
}

/// How a picture is turned from how it is stored to how it is seen: one of the eight EXIF values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Turn(u8);

impl Turn {
    pub const NONE: Self = Self(1);
    pub const LEFT: Self = Self(8);
    pub const RIGHT: Self = Self(6);
    /// Left and right change places.
    pub const FLIP: Self = Self(2);
    /// Above and below do.
    pub const FLOP: Self = Self(4);
    pub const ALL: [Self; 8] = [Self(1), Self(2), Self(3), Self(4), Self(5), Self(6), Self(7), Self(8)];

    /// Anything else is upright.
    pub fn from_exif(value: u8) -> Self {
        if (1..=8).contains(&value) { Self(value) } else { Self::NONE }
    }

    pub fn exif(self) -> u8 {
        self.0
    }

    /// Lying on its side.
    pub fn swaps(self) -> bool {
        self.0 >= 5
    }

    /// Mirrored, but not turned.
    pub fn flips_only(self) -> bool {
        matches!(self.0, 2 | 4)
    }

    /// Where right and down of the stored picture go: x and y, each.
    fn way(self) -> [[i8; 2]; 2] {
        match self.0 {
            2 => [[-1, 0], [0, 1]],
            3 => [[-1, 0], [0, -1]],
            4 => [[1, 0], [0, -1]],
            5 => [[0, 1], [1, 0]],
            6 => [[0, 1], [-1, 0]],
            7 => [[0, -1], [-1, 0]],
            8 => [[0, -1], [1, 0]],
            _ => [[1, 0], [0, 1]],
        }
    }

    /// This one first, and then the other.
    pub fn then(self, next: Self) -> Self {
        let n = next.way();
        let way = self.way().map(|[x, y]| [x * n[0][0] + y * n[1][0], x * n[0][1] + y * n[1][1]]);
        Self::ALL.into_iter().find(|t| t.way() == way).unwrap_or(Self::NONE)
    }

    pub fn back(self) -> Self {
        match self.0 {
            6 => Self(8),
            8 => Self(6),
            _ => self,
        }
    }

    pub fn size(self, [w, h]: [u32; 2]) -> [u32; 2] {
        if self.swaps() { [h, w] } else { [w, h] }
    }
}

/// Width and height with this ratio, about so high, that fit into the room.
fn shaped(high: f64, ratio: f64, room: [u32; 2]) -> [u32; 2] {
    let most = f64::from(room[1]).min(f64::from(room[0]) / ratio);
    let least = f64::from(LEAST) * (1.0 / ratio).max(1.0);
    let high = high.max(least).min(most);
    let one = |v: f64, room: u32| (v.round() as u32).clamp(1, room.max(1));
    [one(high * ratio, room[0]), one(high, room[1])]
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: [u32; 2] = [400, 300];
    const PART: Area = Area { x: 100, y: 50, w: 200, h: 100 };

    fn handle(x: i8, y: i8) -> Handle {
        Handle { x, y }
    }

    fn ends(a: Area) -> [u32; 4] {
        [a.x, a.y, a.x + a.w, a.y + a.h]
    }

    #[test]
    fn each_handle_moves_its_own_sides_only() {
        // Left, top, right, bottom.
        for (h, new) in [
            (handle(-1, -1), [110, 60, 300, 150]),
            (handle(1, -1), [100, 60, 310, 150]),
            (handle(1, 1), [100, 50, 310, 160]),
            (handle(-1, 1), [110, 50, 300, 160]),
            (handle(0, -1), [100, 60, 300, 150]),
            (handle(1, 0), [100, 50, 310, 150]),
            (handle(0, 1), [100, 50, 300, 160]),
            (handle(-1, 0), [110, 50, 300, 150]),
            (Handle::INSIDE, [110, 60, 310, 160]),
        ] {
            let [x, y] = PART.at(h);
            assert_eq!(ends(PART.pull(h, [x + 10.0, y + 10.0], SIZE, None)), new, "{h:?}");
        }
    }

    #[test]
    fn a_handle_that_has_not_moved_changes_nothing() {
        for part in [PART, Area::all(SIZE), Area { x: 3, y: 7, w: 91, h: 53 }] {
            for h in Handle::ALL.into_iter().chain([Handle::INSIDE]) {
                assert_eq!(part.pull(h, part.at(h), SIZE, None), part, "{h:?}");
                assert_eq!(part.pull(h, part.at(h), SIZE, Some([part.w, part.h])), part, "{h:?}, in its shape");
            }
        }
    }

    #[test]
    fn it_never_leaves_the_picture() {
        assert_eq!(ends(PART.pull(handle(-1, -1), [-50.0, -1e12], SIZE, None)), [0, 0, 300, 150]);
        assert_eq!(ends(PART.pull(handle(1, 1), [1e12, 301.0], SIZE, None)), [100, 50, 400, 300]);
        assert_eq!(ends(PART.pull(Handle::INSIDE, [-9.0, 999.0], SIZE, None)), [0, 200, 200, 300]);
        assert!(PART.pull(handle(1, 1), [f64::NAN, f64::INFINITY], SIZE, None).within(SIZE));
    }

    #[test]
    fn a_handle_stops_before_the_side_across() {
        assert_eq!(ends(PART.pull(handle(-1, -1), [390.0, 290.0], SIZE, None)), [292, 142, 300, 150]);
        assert_eq!(ends(PART.pull(handle(1, 1), [0.0, 0.0], SIZE, None)), [100, 50, 108, 58]);
        // Also in a picture that is smaller than the least.
        let tiny = Area::all([5, 3]);
        assert_eq!(tiny.pull(handle(1, 1), [1.0, 1.0], [5, 3], None), tiny);
        assert_eq!(Area::all([1, 1]).pull(handle(-1, 0), [0.4, 0.0], [1, 1], Some([16, 9])), Area::all([1, 1]));
    }

    #[test]
    fn places_between_two_pixels_are_rounded() {
        assert_eq!(ends(PART.pull(handle(-1, -1), [100.49, 50.51], SIZE, None)), [100, 51, 300, 150]);
        assert_eq!(ends(PART.pull(Handle::INSIDE, [100.51, 50.49], SIZE, None)), [101, 50, 301, 150]);
    }

    #[test]
    fn a_fixed_shape_is_kept_from_every_handle_and_the_side_across_stays() {
        for ratio in [[1, 1], [4, 3], [16, 9], [9, 16]] {
            let start = PART.reshaped(SIZE, ratio);
            for h in Handle::ALL {
                for to in [[-80.0, -90.0], [130.0, 95.0], [212.0, 77.0], [390.0, 280.0], [900.0, 20.0]] {
                    let a = start.pull(h, to, SIZE, Some(ratio));
                    assert!(a.within(SIZE), "{h:?} {to:?}: {a:?}");
                    // Whole px: at most half of one off, on each side.
                    let off = f64::from(a.w) - f64::from(a.h) * f64::from(ratio[0]) / f64::from(ratio[1]);
                    assert!(off.abs() <= 0.5 + 0.5 * f64::from(ratio[0]) / f64::from(ratio[1]) + 1e-9, "{ratio:?} {h:?} {to:?}: {a:?}");
                    let (was, is) = (ends(start), ends(a));
                    assert!(h.x != -1 || was[2] == is[2]);
                    assert!(h.x != 1 || was[0] == is[0]);
                    assert!(h.y != -1 || was[3] == is[3]);
                    assert!(h.y != 1 || was[1] == is[1]);
                }
            }
        }
    }

    #[test]
    fn choosing_a_shape_keeps_the_middle_and_as_much_as_fits() {
        assert_eq!(Area::all(SIZE).reshaped(SIZE, [1, 1]), Area { x: 50, y: 0, w: 300, h: 300 });
        assert_eq!(Area::all(SIZE).reshaped(SIZE, [16, 9]), Area { x: 0, y: 38, w: 400, h: 225 });
        let square = PART.reshaped(SIZE, [1, 1]);
        assert_eq!((square, square.reshaped(SIZE, [1, 1])), (Area { x: 130, y: 30, w: 141, h: 141 }, square));
        // At a corner it moves in.
        assert_eq!(Area { x: 380, y: 0, w: 20, h: 80 }.reshaped(SIZE, [1, 1]), Area { x: 360, y: 20, w: 40, h: 40 });
    }

    /// Where a stored pixel is seen, straight from the meaning of the EXIF values: which side of the
    /// picture its first row and its first column are.
    fn seen(orientation: u8, x: u32, y: u32, [w, h]: [u32; 2]) -> [u32; 2] {
        match orientation {
            1 => [x, y],                 // row 0 top, column 0 left
            2 => [w - 1 - x, y],         // top, right
            3 => [w - 1 - x, h - 1 - y], // bottom, right
            4 => [x, h - 1 - y],         // bottom, left
            5 => [y, x],                 // left, top
            6 => [w - 1 - y, x],         // right, top
            7 => [w - 1 - y, h - 1 - x], // right, bottom
            _ => [y, h - 1 - x],         // left, bottom
        }
    }

    #[test]
    fn a_turned_picture_is_cut_where_it_is_seen() {
        let part = Area { x: 1, y: 2, w: 3, h: 2 };
        let size = [7, 5];
        for t in Turn::ALL {
            let (s, o) = (part.stored(size, t), t.exif());
            let mut all: Vec<[u32; 2]> = (s.y..s.y + s.h).flat_map(|y| (s.x..s.x + s.w).map(move |x| seen(o, x, y, size))).collect();
            all.sort_by_key(|p| (p[1], p[0]));
            let want: Vec<[u32; 2]> = (2..4).flat_map(|y| (1..4).map(move |x| [x, y])).collect();
            assert_eq!(all, want, "{o}");
        }
    }

    #[test]
    fn turns_add_up_like_the_pixels_do() {
        let size = [7, 5];
        for a in Turn::ALL {
            assert_eq!(a.then(a.back()), Turn::NONE, "{a:?}");
            for b in Turn::ALL {
                let both = a.then(b);
                // Every stored pixel ends where the two turns bring it, one after the other.
                let (between, end) = (a.size(size), b.size(a.size(size)));
                assert_eq!(both.size(size), end);
                for (x, y) in (0..size[0]).flat_map(|x| (0..size[1]).map(move |y| (x, y))) {
                    let [mx, my] = seen(a.exif(), x, y, between);
                    assert_eq!(seen(both.exif(), x, y, end), seen(b.exif(), mx, my, end), "{a:?} {b:?}");
                }
            }
        }
        assert_eq!(Turn::RIGHT.then(Turn::RIGHT).then(Turn::RIGHT), Turn::LEFT);
    }

    #[test]
    fn the_part_turns_with_the_picture_whatever_the_camera_did() {
        // How it is stored; the part as it is seen at first.
        for camera in Turn::ALL {
            let size = camera.size([9, 6]);
            let part = Area { x: 1, y: 2, w: 4, h: 3 };
            for turn in Turn::ALL {
                let new = part.turned(size, turn);
                assert!(new.within(turn.size(size)));
                assert_eq!(new.stored(turn.size(size), camera.then(turn)), part.stored(size, camera), "the same pixels: {camera:?} {turn:?}");
                assert_eq!(new.turned(turn.size(size), turn.back()), part);
            }
        }
    }
}
