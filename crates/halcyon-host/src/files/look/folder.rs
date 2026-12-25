//! An open folder: a glass frame with its files as small objects of three sheets. The sheets of
//! all of them are drawn on the three of the folder, so that they have real depth without being
//! panels of their own.

use halcyon_proto::display::{Fill, Image, Primitive, Radii, Rect, Rgba};
use glam::Vec2;

use super::super::folder::{Folder, Picture};
use super::super::object::EM;
use super::{AMBER, DARK, Kind, Look, PALE, PX, WHITE, plate, vertical};

/// From one file to the next, and the frame around them, px.
const PITCH: Vec2 = Vec2::new(108.0, 100.0);
const LEFT: f32 = 12.0;
const RIGHT: f32 = 24.0;
const HEAD: f32 = 38.0;
const UP_SIZE: f32 = 26.0;
const FOOT: f32 = 7.0;
/// Room for a file's object; its name is below.
const ROOM: Vec2 = Vec2::new(94.0, 74.0);
const AREA: f32 = 5000.0;
const RADIUS: f32 = 7.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    pub name: String,
    /// "PNG"; empty for a folder.
    pub label: String,
    pub kind: Kind,
    /// Image id and size, px.
    pub picture: Option<(String, (u32, u32))>,
    /// An object for it is in a hand.
    pub held: bool,
}

/// What is in view of an open folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub name: String,
    pub count: String,
    pub range: String,
    pub bar: Option<[f32; 2]>,
    /// In place of files.
    pub message: Option<&'static str>,
    pub columns: usize,
    pub rows: usize,
    /// In rows.
    pub scroll: f32,
    /// The first of `tiles` in the folder.
    pub first: usize,
    pub tiles: Vec<Tile>,
    pub up: bool,
    pub drag: Option<Vec2>,
    /// The item targeted by the laser.
    pub lit: Option<usize>,
}

impl Page {
    pub fn new(name: &str, f: &Folder, lit: Option<usize>, held: impl Fn(&std::path::Path) -> bool) -> Self {
        let seen = f.visible();
        let tiles = f.files[seen.clone()].iter().map(|file| {
            let e = &file.entry;
            let label = e.path.extension().map(|x| x.to_string_lossy().to_uppercase()).filter(|x| e.kind != Kind::Folder && x.chars().count() <= 5).unwrap_or_default();
            let picture = if let Picture::Ready { id, size, shown: true } = &file.picture { Some((id.clone(), *size)) } else { None };
            Tile { name: e.name.clone(), label, kind: e.kind, picture, held: held(&e.path) }
        });
        Self {
            name: name.into(),
            count: f.count(),
            range: f.range(),
            bar: f.bar(),
            message: if !f.readable { Some("This folder can't be read") } else if f.files.is_empty() { Some("Empty") } else { None },
            columns: f.columns(),
            rows: f.rows(),
            scroll: f.scroll(),
            first: seen.start,
            tiles: tiles.collect(),
            up: false,
            drag: None,
            lit,
        }
    }

    /// Size of the sheets, px.
    fn size(&self) -> Vec2 {
        Vec2::new(self.columns as f32, self.rows as f32) * PITCH + Vec2::new(LEFT + RIGHT, HEAD + FOOT)
    }

    /// The same in em.
    pub fn sheet(&self) -> Vec2 {
        self.size() / PX
    }

    /// Where the files are, px from the upper left corner.
    fn area(&self) -> Rect {
        Rect::new(LEFT, HEAD, self.columns as f32 * PITCH.x, self.rows as f32 * PITCH.y)
    }

    fn up_rect(&self) -> Rect {
        Rect::new(self.size().x - RIGHT - UP_SIZE, (HEAD - UP_SIZE) * 0.5, UP_SIZE, UP_SIZE)
    }

    pub fn on_up(&self, at: Vec2) -> bool {
        let at = Vec2::new(at.x, -at.y) / EM * PX + self.size() * 0.5;
        let button = self.up_rect();
        self.up && at.x >= button.x && at.x <= button.right() && at.y >= button.y && at.y <= button.bottom()
    }

    /// The file at a point of the sheet, given from its centre in m, y up; its place in the folder.
    pub fn tile_at(&self, at: Vec2) -> Option<usize> {
        let p = Vec2::new(at.x, -at.y) / EM * PX + self.size() * 0.5;
        let a = self.area();
        if p.x < a.x || p.x >= a.right() || p.y < a.y || p.y >= a.bottom() {
            return None;
        }
        let cell = (p - Vec2::new(a.x, a.y)) / PITCH + Vec2::new(0.0, self.scroll);
        Some(cell.y as usize * self.columns + (cell.x as usize).min(self.columns - 1)).filter(|i| (self.first..self.first + self.tiles.len()).contains(i))
    }

    /// The cell of a file, px.
    fn cell(&self, i: usize) -> Rect {
        let (x, y) = ((i % self.columns) as f32, (i / self.columns) as f32 - self.scroll);
        Rect::new(LEFT + x * PITCH.x, HEAD + y * PITCH.y, PITCH.x, PITCH.y)
    }

    /// Half the size of a file's cell, m.
    pub fn half_cell() -> Vec2 {
        PITCH * 0.5 / PX * EM
    }

    /// Centre of a file, like the point of [`Self::tile_at`], if it is in view.
    pub fn center(&self, i: usize) -> Option<Vec2> {
        let c = self.cell(i);
        let p = Vec2::new(c.x, c.y) + PITCH * 0.5 - self.size() * 0.5;
        let at = Vec2::new(p.x, -p.y) / PX * EM;
        (self.tile_at(at) == Some(i)).then_some(at)
    }
}

/// The object of a file in its cell: as wide as its picture, above the name.
fn object(cell: Rect, t: &Tile) -> Rect {
    let shape = match &t.picture {
        Some((_, (w, h))) => *w as f32 / (*h).max(1) as f32,
        None if t.kind == Kind::Folder => 1.3,
        None => 0.95,
    }
    .clamp(0.72, 1.5);
    let mut size = Vec2::new((AREA * shape).sqrt(), (AREA / shape).sqrt());
    size *= (ROOM / size).min_element().min(1.0);
    Rect::new(cell.x + (cell.w - size.x) * 0.5, cell.y + 3.0 + (ROOM.y - size.y) * 0.5, size.x, size.y)
}

fn sheet(rect: Rect, fill: Fill, width: f32, color: Rgba) -> Primitive {
    let Primitive::Rect { rect, fill, border, shadow, .. } = plate(rect, fill, width, color) else { unreachable!() };
    Primitive::Rect { rect, radii: Radii::all(RADIUS), fill, border, shadow }
}

impl Look {
    /// The back, middle and front sheet of an open folder, without a margin.
    pub(super) fn folder(&mut self, p: &Page, lit: bool, out: [&mut Vec<Primitive>; 3], origins: [[f32; 2]; 3]) {
        let [back, middle, front] = out;
        let size = p.size();
        let at = |k: usize, r: Rect| Rect::new(r.x + origins[k][0], r.y + origins[k][1], r.w, r.h);
        let whole = Rect::new(0.0, 0.0, size.x, size.y);
        let edge = if lit { AMBER } else { Rgba::new(230, 238, 250, 170) };
        back.push(plate(at(0, whole), vertical(&[(0.0, Rgba::new(38, 43, 56, 250)), (1.0, Rgba::new(18, 21, 30, 251))]), 1.2, Rgba::new(196, 204, 216, 130)));
        front.push(plate(at(2, whole), vertical(&[(0.0, WHITE.with_alpha(0.06)), (0.25, WHITE.with_alpha(0.0))]), if lit { 1.8 } else { 1.1 }, edge));

        // A row that is only partly in view is cut off at the title and at the lower edge.
        let area = p.area();
        let clip = Rect::new(4.0, area.y - 1.0, area.right() + 2.0, area.h + 2.0);
        for (k, list) in [&mut *back, &mut *middle, &mut *front].into_iter().enumerate() {
            list.push(Primitive::PushClip { rect: at(k, clip), radii: Radii::default() });
        }
        for (i, t) in p.tiles.iter().enumerate().map(|(i, t)| (p.first + i, t)) {
            let cell = p.cell(i);
            let r = object(cell, t);
            let tone = t.kind.color();
            back.push(sheet(at(0, r), vertical(&[(0.0, tone.with_alpha(0.9)), (1.0, tone.with_alpha(0.55))]), 1.0, tone));

            let m = at(1, r);
            let (cx, cy) = (m.x + m.w * 0.5, m.y + m.h * 0.5);
            match &t.picture {
                Some((id, (w, h))) => {
                    let shape = *w as f32 / (*h).max(1) as f32;
                    // See `Look::middle`: images are fitted into the middle of a square.
                    let long = if shape > r.w / r.h { r.h * shape } else { r.w / shape }.max(r.w.max(r.h));
                    middle.push(sheet(m, Fill::Solid(DARK), 0.0, DARK));
                    middle.push(Primitive::PushClip { rect: m, radii: Radii::all(RADIUS) });
                    middle.push(Primitive::Image(Image { id: id.clone(), rect: Rect::new(cx - long * 0.5, cy - long * 0.5, long, long), tint: None }));
                    middle.push(Primitive::PopClip);
                    middle.push(sheet(m, Fill::None, 0.8, tone.with_alpha(0.6)));
                }
                None => {
                    let dark = |a| Rgba::new((tone.0[0] / 5) + 12, (tone.0[1] / 5) + 14, (tone.0[2] / 5) + 20, a);
                    middle.push(sheet(m, vertical(&[(0.0, dark(165)), (1.0, dark(235))]), 0.8, tone.with_alpha(0.5)));
                    middle.push(Primitive::Image(Image { id: t.kind.icon().into(), rect: Rect::new(cx - 17.0, cy - 22.0, 34.0, 34.0), tint: Some(tone) }));
                }
            }

            let f = at(2, r);
            let taken = t.held || p.lit == Some(i);
            let shade = vertical(&[(0.0, WHITE.with_alpha(0.08)), (0.5, DARK.with_alpha(0.0)), (1.0, DARK.with_alpha(0.62))]);
            front.push(sheet(f, shade, if taken { 2.0 } else { 0.9 }, if taken { AMBER } else { Rgba::new(230, 238, 250, 170) }));
            if t.held {
                // Out in a hand: a second line around it.
                front.push(sheet(Rect::new(f.x - 3.5, f.y - 3.5, f.w + 7.0, f.h + 7.0), Fill::None, 1.0, AMBER.with_alpha(0.7)));
            }
            self.text(&t.label, 11.0, 700, WHITE, f.x + 6.0, f.bottom() - 18.0, f.w - 10.0, front);
            let c = at(2, cell);
            self.centered(&t.name, 11.5, 600, if taken { AMBER } else { WHITE }, c.x + 4.0, c.y + ROOM.y + 6.0, c.w - 8.0, front);
        }
        for list in [back, middle, &mut *front] {
            list.push(Primitive::PopClip);
        }

        let head = at(2, Rect::new(LEFT + 6.0, 0.0, size.x - LEFT - RIGHT - 6.0, HEAD));
        front.push(Primitive::Image(Image { id: "file:folder-small".into(), rect: Rect::new(head.x, head.y + 10.0, 18.0, 18.0), tint: Some(PALE) }));
        let mut right = head.right();
        if p.up {
            let rect = at(2, p.up_rect());
            front.push(sheet(rect, Fill::Solid(DARK.with_alpha(0.7)), 1.0, PALE));
            front.push(Primitive::Image(Image { id: "file:up".into(), rect, tint: Some(WHITE) }));
            right -= UP_SIZE + 8.0;
        }
        if let Some(drag) = p.drag {
            let point = Vec2::new(drag.x, -drag.y) / EM * PX + size * 0.5;
            let r = 10.0;
            front.push(super::disc(origins[2][0] + point.x, origins[2][1] + point.y, r,
                AMBER.with_alpha(0.32), Some(halcyon_proto::display::Border { width: 1.8, color: AMBER }), None));
        }
        if !p.range.is_empty() {
            let used = self.width(&p.range, 11.5, 600);
            self.text(&p.range, 11.5, 600, PALE, right - used, head.y + 12.0, used + 1.0, front);
            right -= used + 12.0;
        }
        let x = head.x + 25.0;
        let count = self.width(&p.count, 11.5, 500).min(right - x - 30.0);
        let used = self.text(&p.name, 14.0, 700, WHITE, x, head.y + 10.0, (right - x - count - 9.0).max(20.0), front);
        self.text(&p.count, 11.5, 500, PALE, x + used + 9.0, head.y + 12.0, count + 1.0, front);

        if let Some(message) = p.message {
            let a = at(2, area);
            self.centered(message, 13.0, 500, PALE, a.x, a.y + a.h * 0.5 - 16.0, a.w, front);
        }
        if let Some([start, long]) = p.bar {
            // Above the three-dot button, which is on the edge.
            let track = at(2, Rect::new(size.x - 17.0, area.y + 2.0, 4.0, area.h - 58.0));
            let bar = |y, h, color| Primitive::Rect { rect: Rect::new(track.x, y, track.w, h), radii: Radii::all(2.0), fill: Fill::Solid(color), border: None, shadow: None };
            front.push(bar(track.y, track.h, WHITE.with_alpha(0.14)));
            front.push(bar(track.y + start * track.h, long * track.h, AMBER));
        }
    }
}

/// For the tests of the whole look.
#[cfg(test)]
pub fn sample(n: usize) -> Page {
    use super::super::preview::{Entry, Listing};
    let kinds = [Kind::Image, Kind::Document, Kind::Folder];
    let entries = (0..n).map(|i| Entry { path: format!("/nowhere/{i}.png").into(), name: "a rather long file name.txt".into(), kind: kinds[i % 3] }).collect();
    let mut f = Folder::new(Listing { entries, total: n, readable: true });
    for file in f.files.iter_mut().step_by(4) {
        file.picture = Picture::Ready { id: "cover:1".into(), size: (192, 100), shown: true };
    }
    f.drive = 1.0;
    f.step(0.03);
    Page::new("A folder with quite a long name that has to be cut", &f, Some(1), |p| p.ends_with("2.png"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_finds_its_file_also_while_scrolling() {
        for n in [0, 1, 4, 13, 15, 16, 400] {
            let p = sample(n);
            let whole = (p.first..p.first + p.tiles.len()).filter(|&i| p.center(i).is_some()).count();
            assert!(whole >= n.min(10), "{n}: {whole}");
            assert_eq!(p.tile_at(p.sheet() * EM * 0.499), None, "the frame");
            assert_eq!(p.tile_at(Vec2::new(0.0, p.sheet().y * EM * 0.49)), None, "the title");
        }
        let p = sample(400);
        assert!(p.scroll > 0.0 && p.tiles.len() == 20);
        assert_eq!(p.tile_at(p.center(7).unwrap()), Some(7));
    }

    #[test]
    fn objects_have_the_shape_of_their_picture_within_their_room() {
        let cell = Rect::new(0.0, 0.0, PITCH.x, PITCH.y);
        for size in [(100, 100), (300, 100), (100, 300), (160, 100)] {
            let t = Tile { name: String::new(), label: String::new(), kind: Kind::Image, picture: Some(("cover:1".into(), size)), held: false };
            let r = object(cell, &t);
            assert!(r.w <= ROOM.x + 0.01 && r.h <= ROOM.y + 0.01 && r.x > 0.0 && r.y > 0.0, "{size:?}: {r:?}");
        }
    }
}
