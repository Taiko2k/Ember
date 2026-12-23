//! The look of a file object ("Strata"): three floating sheets of glass. The back one has the
//! colour of the file's kind, the middle one its picture or icon and, on a short stem below, the
//! nodes to drag from (copy, move), the front one is clear and says what it is.

use ember_proto::display::{Border, DisplayList, Fill, Image, Primitive, Radii, Rect, Rgba, Shadow, Stop};
use ember_ui::text::TextLayout;
use ember_ui::{Fonts, TextStyle};
use glam::Vec2;

use super::object::{EM, NODE_DROP_EM, NODE_RADIUS_EM, NODE_SIDE_EM};

/// Panel px per em.
const PX: f32 = 10.0;
/// Room beside, and above and below the middle sheet, for the nodes with their icons, em.
const MARGIN: Vec2 = Vec2::new(3.6, 5.4);
/// Size of a node's icon, and its centre below the node's, em.
const NODE_ICON: f32 = 1.6;
const NODE_ICON_DROP: f32 = 2.3;
const RADIUS: f32 = 1.4;
/// Area of an object with a picture, em², and the shapes it is kept within (width / height).
const AREA: f32 = 228.0;
const SHAPES: [f32; 2] = [0.55, 1.9];
const PLAIN: Vec2 = Vec2::new(15.0, 17.0);
/// An open folder: files per page, and the size of each one's tile, em.
const COLUMNS: usize = 6;
const ROWS: usize = 4;
pub const PAGE: usize = COLUMNS * ROWS;
const TILE: Vec2 = Vec2::new(9.6, 9.4);
const FRAME: f32 = 1.4;
/// Longer side of the full picture, em (0.5 m).
const EXPANDED: f32 = 59.0;

const AMBER: Rgba = Rgba::new(255, 184, 107, 255);
const RED: Rgba = Rgba::new(255, 92, 84, 255);
const DARK: Rgba = Rgba::new(8, 10, 15, 255);
const WHITE: Rgba = Rgba::new(255, 255, 255, 255);
const PALE: Rgba = Rgba::new(206, 214, 224, 255);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Document,
    Image,
    Video,
    Audio,
    Archive,
    Code,
    Folder,
}

impl Kind {
    /// By extension, in lower case.
    pub fn of(ext: &str) -> Self {
        match ext {
            "png" | "jpg" | "jpeg" | "jpe" | "jfif" | "gif" | "webp" | "avif" | "heic" | "heif" | "jxl" | "svg" | "bmp" | "tif" | "tiff" | "ico" | "xcf" | "kra"
            | "psd" | "raw" | "dng" | "cr2" | "cr3" | "nef" | "arw" | "exr" => Kind::Image,
            "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "ogv" | "mpg" | "mpeg" | "wmv" => Kind::Video,
            "mp3" | "flac" | "ogg" | "oga" | "opus" | "wav" | "m4a" | "aac" | "wma" | "aiff" | "mid" | "midi" => Kind::Audio,
            "zip" | "tar" | "gz" | "tgz" | "xz" | "bz2" | "zst" | "7z" | "rar" | "iso" | "deb" | "rpm" | "flatpak" | "appimage" => Kind::Archive,
            "rs" | "c" | "h" | "cpp" | "hpp" | "cc" | "py" | "js" | "ts" | "tsx" | "jsx" | "go" | "java" | "kt" | "swift" | "rb" | "php" | "sh" | "fish" | "lua" | "cs"
            | "zig" | "html" | "css" | "scss" | "json" | "toml" | "yaml" | "yml" | "xml" | "qml" | "sql" | "glsl" | "frag" | "vert" | "wgsl" => Kind::Code,
            _ => Kind::Document,
        }
    }

    pub fn color(self) -> Rgba {
        match self {
            Kind::Document => Rgba::new(150, 184, 226, 255),
            Kind::Image => Rgba::new(128, 214, 176, 255),
            Kind::Video => Rgba::new(236, 134, 150, 255),
            Kind::Audio => Rgba::new(186, 160, 240, 255),
            Kind::Archive => Rgba::new(226, 212, 140, 255),
            Kind::Code => Rgba::new(122, 212, 228, 255),
            Kind::Folder => Rgba::new(196, 204, 216, 255),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Kind::Document => "file:document",
            Kind::Image => "file:image",
            Kind::Video => "file:video",
            Kind::Audio => "file:audio",
            Kind::Archive => "file:archive",
            Kind::Code => "file:code",
            Kind::Folder => "file:folder",
        }
    }
}

/// The picture of a kind, by its image id.
pub fn icon_svg(id: &str) -> Option<String> {
    let path = match id.strip_prefix("file:")? {
        "document" => "M6 3h8l4 4v14H6zM14 3v4h4M9 12h6M9 16h6",
        "image" => "M4 5h16v14H4zM4 16l5-5 4 4 3-3 4 4M15.5 8.5h.01",
        "video" => "M3.5 5.5h17v13h-17zM10 9v6l5-3z",
        "audio" => "M9 17.5V6l10-2v11.5M9 17.5a2.5 2.5 0 11-5 0 2.5 2.5 0 015 0zM19 15.500a2.5 2.5 0 11-5 0 2.5 2.5 0 015 0z",
        "archive" => "M4 4h16v5H4zM5.500 9v11h13V9M10 13h4",
        "code" => "M8.500 7L3.500 12l5 5M15.500 7l5 5-5 5M13.500 5l-3 14",
        "copy" => "M8.500 8.500h12v12h-12zM15.500 8.500v-5h-12v12h5",
        "move" => "M3 12h17M13.500 5.500L20 12l-6.500 6.500",
        "folder" => "M3.500 6h6l2 2.500h9V19h-17z",
        _ => return None,
    };
    // Those of the nodes are shown small.
    let width = if matches!(id, "file:copy" | "file:move") { 2.0 } else { 1.3 };
    Some(format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'><path d='{path}' fill='none' stroke='#fff' stroke-width='{width}' stroke-linecap='round' stroke-linejoin='round'/></svg>"
    ))
}

/// The page of an open folder that is shown.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    /// Name, kind and picture.
    pub tiles: Vec<(String, Kind, Option<String>)>,
    /// A press would take this one out.
    pub lit: Option<usize>,
}

impl Page {
    fn columns(&self) -> usize {
        self.tiles.len().clamp(3, COLUMNS)
    }

    fn sheet(&self) -> Vec2 {
        let rows = self.tiles.len().div_ceil(self.columns()).max(1);
        Vec2::new(self.columns() as f32, rows as f32) * TILE + Vec2::splat(2.0 * FRAME)
    }

    /// The tile at a point of the sheet, given from its centre in m, y up.
    pub fn tile_at(&self, at: Vec2) -> Option<usize> {
        let p = (Vec2::new(at.x, -at.y) / EM + self.sheet() * 0.5 - Vec2::splat(FRAME)) / TILE;
        let (x, y) = (p.x.floor(), p.y.floor());
        if x < 0.0 || y < 0.0 || x as usize >= self.columns() {
            return None;
        }
        Some(y as usize * self.columns() + x as usize).filter(|i| *i < self.tiles.len())
    }

    /// Centre of a tile, like the point of [`Self::tile_at`].
    pub fn center(&self, tile: usize) -> Vec2 {
        let cell = Vec2::new((tile % self.columns()) as f32 + 0.5, (tile / self.columns()) as f32 + 0.5);
        let p = cell * TILE + Vec2::splat(FRAME) - self.sheet() * 0.5;
        Vec2::new(p.x, -p.y) * EM
    }
}

/// Everything the drawing depends on; the panels are only drawn again when it changes.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub kind: Kind,
    pub label: String,
    pub name: String,
    pub size: String,
    /// Image id and size, px.
    pub picture: Option<(String, (u32, u32))>,
    /// The files of an open folder.
    pub page: Option<Page>,
    pub expanded: bool,
    /// A grip would take it.
    pub lit: bool,
    /// A press would drag from this node, or does: copy, move.
    pub node_lit: [bool; 2],
    /// The nodes: not while the object is only passing through.
    pub node: bool,
}

impl View {
    /// Size of its sheets, em.
    pub fn sheet(&self) -> Vec2 {
        if let Some(p) = &self.page {
            return p.sheet();
        }
        let Some((_, (w, h))) = &self.picture else { return PLAIN };
        let shape = *w as f32 / (*h).max(1) as f32;
        if self.expanded {
            return if shape >= 1.0 { Vec2::new(EXPANDED, EXPANDED / shape) } else { Vec2::new(EXPANDED * shape, EXPANDED) }.max(Vec2::splat(4.0));
        }
        let shape = shape.clamp(SHAPES[0], SHAPES[1]);
        Vec2::new((AREA * shape).sqrt(), (AREA / shape).sqrt())
    }

    pub fn half_m(&self) -> Vec2 {
        self.sheet() * EM * 0.5
    }
}

pub fn width_m(list: &DisplayList) -> f32 {
    list.size[0] / PX * EM
}

pub struct Look {
    fonts: Fonts,
}

fn vertical(stops: &[(f32, Rgba)]) -> Fill {
    Fill::Linear { from: [0.0, 0.0], to: [0.0, 1.0], stops: stops.iter().map(|&(at, color)| Stop { at, color }).collect() }
}

fn plate(rect: Rect, fill: Fill, width: f32, color: Rgba) -> Primitive {
    Primitive::Rect { rect, radii: Radii::all(RADIUS * PX), fill, border: Some(Border { width, color }), shadow: None }
}

fn disc(x: f32, y: f32, r: f32, fill: Rgba, border: Option<Border>, shadow: Option<Shadow>) -> Primitive {
    Primitive::Rect { rect: Rect::new(x - r, y - r, 2.0 * r, 2.0 * r), radii: Radii::all(r), fill: Fill::Solid(fill), border, shadow }
}

impl Look {
    pub fn new() -> Self {
        Self { fonts: Fonts::embedded() }
    }

    /// Back, middle and front sheet, each centred on the object's axis.
    pub fn sheets(&mut self, v: &View) -> [DisplayList; 3] {
        let size = v.sheet() * PX;
        let sheet = Rect::new(0.0, 0.0, size.x, size.y);
        let tone = v.kind.color();
        let mut back = DisplayList::new([size.x, size.y], 2.0);
        let mut front = back.clone();
        if v.expanded {
            // Only a thin edge around the picture.
            back.prims.push(plate(sheet, Fill::Solid(tone.with_alpha(0.25)), 1.0, tone.with_alpha(0.5)));
        } else {
            let fill = Fill::Linear { from: [0.8, 0.0], to: [0.2, 1.0], stops: vec![Stop { at: 0.0, color: tone.with_alpha(0.85) }, Stop { at: 1.0, color: tone.with_alpha(0.3) }] };
            back.prims.push(plate(sheet, fill, 1.2, tone.with_alpha(0.9)));
        }

        let m = MARGIN * PX;
        let mut middle = DisplayList::new([size.x + 2.0 * m.x, size.y + 2.0 * m.y], 2.0);
        self.middle(v, Rect::new(m.x, m.y, size.x, size.y), &mut middle.prims);

        let edge = if v.lit { AMBER } else { Rgba::new(230, 238, 250, 120) };
        front.prims.push(plate(sheet, if v.expanded { Fill::None } else { vertical(&[(0.0, WHITE.with_alpha(0.1)), (0.3, WHITE.with_alpha(0.01)), (1.0, DARK.with_alpha(0.2))]) }, if v.lit { 1.8 } else { 1.0 }, edge));
        if !v.expanded {
            // Light catches the upper edge.
            front.prims.push(Primitive::Line { from: [RADIUS * PX, 0.8], to: [size.x - RADIUS * PX, 0.8], width: 1.2, color: if v.lit { AMBER } else { WHITE.with_alpha(0.9) } });
            self.caption(v, Rect::new(10.0, size.y - 32.0, size.x - 18.0, 25.0), &mut front.prims);
        }
        for list in [&mut back, &mut middle, &mut front] {
            list.font_table_hash = Some(self.fonts.table_info().hash);
        }
        [back, middle, front]
    }

    fn middle(&mut self, v: &View, sheet: Rect, out: &mut Vec<Primitive>) {
        let tone = v.kind.color();
        let radii = Radii::all(RADIUS * PX);
        let (cx, cy) = (sheet.x + sheet.w * 0.5, sheet.y + sheet.h * 0.5);
        if let Some(page) = &v.page {
            self.page(page, sheet, tone, out);
        } else if let Some((id, (w, h))) = &v.picture {
            let shape = *w as f32 / (*h).max(1) as f32;
            // It covers the sheet; what sticks out is cut off. The renderer fits images into the
            // middle of a square with the rectangle's shorter side.
            let long = if shape > sheet.w / sheet.h { sheet.h * shape } else { sheet.w / shape }.max(sheet.w.max(sheet.h));
            out.push(Primitive::Rect { rect: sheet, radii, fill: Fill::Solid(DARK.with_alpha(0.6)), border: None, shadow: None });
            out.push(Primitive::PushClip { rect: sheet, radii });
            out.push(Primitive::Image(Image { id: id.clone(), rect: Rect::new(cx - long * 0.5, cy - long * 0.5, long, long), tint: None }));
            if !v.expanded {
                let h = sheet.h.min(62.0);
                let rect = Rect::new(sheet.x, sheet.bottom() - h, sheet.w, h);
                out.push(Primitive::Rect { rect, radii: Radii::default(), fill: vertical(&[(0.0, DARK.with_alpha(0.0)), (1.0, DARK.with_alpha(0.86))]), border: None, shadow: None });
            }
            out.push(Primitive::PopClip);
            out.push(plate(sheet, Fill::None, 0.8, tone.with_alpha(0.6)));
            if v.kind == Kind::Video {
                out.push(disc(cx, cy, 15.0, DARK.with_alpha(0.66), None, None));
                out.push(Primitive::Image(Image { id: "icon:play".into(), rect: Rect::new(cx - 9.0, cy - 9.0, 18.0, 18.0), tint: Some(WHITE) }));
            }
        } else {
            out.push(plate(sheet, vertical(&[(0.0, Rgba::new(16, 20, 28, 90)), (1.0, Rgba::new(16, 20, 28, 190))]), 0.8, tone.with_alpha(0.45)));
            out.push(Primitive::Image(Image { id: v.kind.icon().into(), rect: Rect::new(cx - 34.0, cy - 50.0, 68.0, 68.0), tint: Some(tone) }));
        }
        if v.expanded {
            let mut line = Rect::new(sheet.x + 4.0, sheet.bottom() + 5.0, sheet.w * 0.5 - NODE_SIDE_EM * PX - 16.0, 25.0);
            line.w = line.w.max(40.0);
            self.caption(v, line, out);
        }
        if v.node {
            let y = sheet.bottom() + NODE_DROP_EM * PX;
            let r = NODE_RADIUS_EM * PX;
            for (side, color, icon, lit) in [(-1.0, AMBER, "file:copy", v.node_lit[0]), (1.0, RED, "file:move", v.node_lit[1])] {
                let x = cx + side * NODE_SIDE_EM * PX;
                out.push(Primitive::Line { from: [x, sheet.bottom()], to: [x, y - r], width: 1.4, color: Rgba::new(223, 230, 240, 170) });
                let glow = Shadow { offset: [0.0, 0.0], blur: if lit { 8.0 } else { 4.0 }, spread: 1.0, color: color.with_alpha(if lit { 0.8 } else { 0.4 }) };
                out.push(disc(x, y, if lit { r * 1.25 } else { r }, if lit { color } else { DARK }, Some(Border { width: 2.2, color }), Some(glow)));
                let (half, at) = (NODE_ICON * PX * 0.5, y + NODE_ICON_DROP * PX);
                // Dark behind it, as it may hang in front of a white window.
                out.push(disc(x, at, half * 1.4, DARK.with_alpha(0.7), None, None));
                out.push(Primitive::Image(Image { id: icon.into(), rect: Rect::new(x - half, at - half, 2.0 * half, 2.0 * half), tint: Some(if lit { color } else { PALE }) }));
            }
        }
    }

    /// An open folder: its files in a frame.
    fn page(&mut self, page: &Page, sheet: Rect, tone: Rgba, out: &mut Vec<Primitive>) {
        out.push(plate(sheet, Fill::Solid(Rgba::new(16, 20, 28, 215)), 1.2, tone.with_alpha(0.7)));
        if page.tiles.is_empty() {
            self.text("Empty", 12.0, 500, PALE, sheet.x + sheet.w * 0.5 - 17.0, sheet.y + sheet.h * 0.5 - 8.0, 60.0, out);
        }
        let tile = TILE * PX;
        for (i, (name, kind, picture)) in page.tiles.iter().enumerate() {
            let c = page.center(i) / EM * PX;
            let (cx, cy) = (sheet.x + sheet.w * 0.5 + c.x, sheet.y + sheet.h * 0.5 - c.y);
            if page.lit == Some(i) {
                out.push(plate(Rect::new(cx - tile.x * 0.5 + 2.0, cy - tile.y * 0.5 + 2.0, tile.x - 4.0, tile.y - 4.0), Fill::Solid(AMBER.with_alpha(0.16)), 1.4, AMBER));
            }
            let (id, half, tint) = match picture {
                Some(id) => (id.clone(), 30.0, None),
                None => (kind.icon().to_owned(), 22.0, Some(kind.color())),
            };
            out.push(Primitive::Image(Image { id, rect: Rect::new(cx - half, cy - 9.0 - half, 2.0 * half, 2.0 * half), tint }));
            let room = tile.x - 12.0;
            let at = out.len();
            let used = self.text(name, 11.5, 500, WHITE, cx - room * 0.5, cy + 25.0, room, out);
            // Centred under the picture.
            for p in &mut out[at..] {
                if let Primitive::Text(run) = p {
                    run.origin[0] += (room - used) * 0.5;
                }
            }
        }
    }

    /// The kind in large letters, then the name above the size.
    fn caption(&mut self, v: &View, at: Rect, out: &mut Vec<Primitive>) {
        let used = self.text(&v.label, 17.5, 600, WHITE, at.x, at.y + 1.0, at.w, out);
        let (x, left) = (at.x + used + 8.0, at.w - used - 8.0);
        if left > 24.0 {
            self.text(&v.name, 9.5, 500, WHITE, x, at.y + if v.size.is_empty() { 6.0 } else { 0.0 }, left, out);
            self.text(&v.size, 8.4, 400, PALE, x, at.y + 12.5, left, out);
        }
    }

    /// One line, cut off with an ellipsis; its width.
    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, text: &str, size: f32, weight: u16, color: Rgba, x: f32, y: f32, room: f32, out: &mut Vec<Primitive>) -> f32 {
        // A file name may hold anything, a line break too.
        let clean: Vec<char> = text.chars().map(|c| if c.is_control() { ' ' } else { c }).take(200).collect();
        if clean.is_empty() {
            return 0.0;
        }
        let style = TextStyle { family: None, size, weight, color, tabular: false, line_height: 1.3 };
        let mut layout = TextLayout::new(&mut self.fonts);
        let mut fits = |fonts: &mut Fonts, n: usize| {
            let s: String = if n == clean.len() { clean.iter().collect() } else { clean[..n].iter().collect::<String>().trim_end().to_owned() + "…" };
            layout.layout(fonts, &s, &style, None)[0] <= room
        };
        let (mut low, mut high) = (0, clean.len());
        if !fits(&mut self.fonts, high) {
            while low + 1 < high {
                let mid = (low + high) / 2;
                if fits(&mut self.fonts, mid) { low = mid } else { high = mid }
            }
            fits(&mut self.fonts, low);
        }
        out.extend(layout.glyph_runs(&self.fonts, x, y, room, 0.0, &style).into_iter().map(Primitive::Text));
        layout.size[0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(picture: Option<(u32, u32)>, expanded: bool) -> View {
        View {
            kind: Kind::Image,
            label: "PNG".into(),
            name: "a name that is far too long for the sheet it is on.png".into(),
            size: "8.1 MB".into(),
            picture: picture.map(|p| ("cover:1".into(), p)),
            page: None,
            expanded,
            lit: false,
            node_lit: [false; 2],
            node: true,
        }
    }

    #[test]
    fn sheets_take_the_shape_of_the_picture() {
        assert_eq!(view(None, true).sheet(), PLAIN, "nothing to expand");
        let wide = view(Some((1600, 1000)), false).sheet();
        assert!((wide.x / wide.y - 1.6).abs() < 1e-3 && (wide.x * wide.y - AREA).abs() < 0.1);
        let strip = view(Some((9000, 300)), false).sheet();
        assert!((strip.x / strip.y - SHAPES[1]).abs() < 1e-3);
        assert_eq!(view(Some((1000, 2000)), true).sheet(), Vec2::new(EXPANDED * 0.5, EXPANDED));
    }

    #[test]
    fn every_look_is_a_valid_panel_with_its_text_inside() {
        let mut look = Look::new();
        let hash = Fonts::embedded().table_info().hash;
        for (p, e) in [(None, false), (Some((800, 500)), false), (Some((800, 500)), true), (Some((300, 900)), true)] {
            let sheets = look.sheets(&view(p, e));
            for list in &sheets {
                crate::panels::module_panels::validate(list, hash).unwrap();
                for prim in &list.prims {
                    if let Primitive::Text(run) = prim {
                        let end = run.origin[0] + run.glyphs.last().map_or(0.0, |g| g.x);
                        assert!(end < list.size[0] && run.origin[1] < list.size[1], "{p:?} {e}: {end} of {:?}", list.size);
                    }
                }
            }
            assert!(sheets.iter().flat_map(|l| &l.prims).any(|p| matches!(p, Primitive::Text(_))));
        }
    }

    #[test]
    fn a_folder_page_finds_its_tiles() {
        for n in [0, 1, 4, 13, PAGE] {
            let page = Page { tiles: vec![("a rather long file name.txt".into(), Kind::Document, None); n], lit: None };
            for i in 0..n {
                assert_eq!(page.tile_at(page.center(i)), Some(i));
            }
            assert_eq!(page.tile_at(page.sheet() * EM * 0.499), None, "the frame");
            let v = View { page: Some(page), kind: Kind::Folder, expanded: true, ..view(None, true) };
            for list in Look::new().sheets(&v) {
                crate::panels::module_panels::validate(&list, Fonts::embedded().table_info().hash).unwrap();
            }
        }
    }

    #[test]
    fn every_kind_has_an_icon() {
        for k in [Kind::Document, Kind::Image, Kind::Video, Kind::Audio, Kind::Archive, Kind::Code, Kind::Folder] {
            assert!(icon_svg(k.icon()).is_some(), "{k:?}");
        }
        assert!(icon_svg("file:copy").is_some() && icon_svg("file:move").is_some());
    }
}
