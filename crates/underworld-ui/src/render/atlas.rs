//! Shelf-packed RGBA atlas (CPU side bookkeeping only; the renderer owns the VkImage).

pub struct Shelf {
    y: u32,
    h: u32,
    x: u32,
}

pub struct Atlas {
    pub size: u32,
    shelves: Vec<Shelf>,
    next_y: u32,
}

impl Atlas {
    pub fn new(size: u32) -> Self {
        Atlas {
            size,
            shelves: vec![],
            next_y: 0,
        }
    }

    pub fn clear(&mut self) {
        self.shelves.clear();
        self.next_y = 0;
    }

    /// Reserve a w x h rect (1 px padding is added on every side). Returns the top-left of the
    /// usable (unpadded) area.
    pub fn alloc(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        let (pw, ph) = (w + 2, h + 2);
        if pw > self.size || ph > self.size {
            return None;
        }
        for s in self.shelves.iter_mut() {
            if s.h >= ph && s.h <= ph + ph / 2 + 2 && s.x + pw <= self.size {
                let x = s.x;
                s.x += pw;
                return Some((x + 1, s.y + 1));
            }
        }
        if self.next_y + ph > self.size {
            return None;
        }
        let y = self.next_y;
        self.next_y += ph;
        self.shelves.push(Shelf { y, h: ph, x: pw });
        Some((1, y + 1))
    }
}
