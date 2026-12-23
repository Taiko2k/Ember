//! The controllers of the control legend, as our own simplified line art: from the front, and a
//! smaller one from the side, where the trigger is seen. Drawn for the right hand; the left one is
//! the mirror image, as the real ones are. The proportions were measured on the real controllers.

use glam::Vec2;

use crate::legend::{Model, Part};

/// Both views of a controller, px.
pub const SIZE: Vec2 = Vec2::new(204.0, 214.0);
/// Images are fitted into a square.
pub const SQUARE: f32 = 214.0;
/// The bottom of all controllers from the front; the side view ends higher.
#[cfg(test)]
pub const SIDE: f32 = 148.0;

/// Where a button is, and the way its line takes over the drawing to the edge at x = 0.
pub struct Control {
    pub at: Vec2,
    /// Of a round one, the radius twice.
    pub half: Vec2,
    pub way: &'static [(f32, f32)],
}

/// The trigger's line runs over the top of the front view, the others leave it towards the middle
/// of the legend. From top to bottom as in [`crate::legend::Pad::parts`], or the lines cross.
pub fn control(model: Model, part: Part) -> Control {
    let round = |x, y, r, way| Control { at: Vec2::new(x, y), half: Vec2::splat(r), way };
    let long = |x, y, w, h, way| Control { at: Vec2::new(x, y), half: Vec2::new(w, h), way };
    match (model, part) {
        (Model::Index, Part::Trigger) => long(157.0, 31.0, 6.0, 9.0, &[(150.0, 31.0), (142.0, 23.0), (142.0, 3.0), (0.0, 3.0)]),
        (Model::Index, Part::Stick) => round(57.0, 40.0, 9.5, &[(43.0, 23.0), (0.0, 23.0)]),
        (Model::Index, Part::High) => round(16.0, 45.0, 6.3, &[(0.0, 45.0)]),
        (Model::Index, Part::Low) => round(19.0, 60.0, 6.3, &[(0.0, 60.0)]),
        (Model::Index, _) if part == Part::Menu => round(30.0, 71.5, 3.8, &[(21.0, 75.0), (0.0, 75.0)]),
        (Model::Index, _) => long(23.5, 121.0, 4.5, 40.0, &[(23.0, 121.0), (0.0, 121.0)]),

        (Model::Touch, Part::Trigger) => long(158.0, 33.0, 7.0, 14.0, &[(150.0, 37.0), (142.0, 29.0), (142.0, 3.0), (0.0, 3.0)]),
        (Model::Touch, Part::Stick) => round(76.0, 41.0, 10.5, &[(59.0, 24.0), (0.0, 24.0)]),
        (Model::Touch, Part::High) => round(40.0, 50.0, 8.0, &[(0.0, 50.0)]),
        (Model::Touch, Part::Low) => round(57.0, 70.0, 8.0, &[(0.0, 70.0)]),
        (Model::Touch, Part::Menu) => round(83.0, 73.0, 6.5, &[(69.0, 87.0), (0.0, 87.0)]),
        (Model::Touch, _) => long(50.0, 126.0, 8.0, 14.0, &[(41.0, 126.0), (0.0, 126.0)]),

        (Model::Wand, Part::Trigger) => long(172.0, 62.0, 5.0, 5.0, &[(166.0, 63.0), (142.0, 39.0), (142.0, 3.0), (0.0, 3.0)]),
        (Model::Wand, Part::Stick) => round(54.0, 115.0, 17.0, &[(0.0, 115.0)]),
        (Model::Wand, Part::Grip) => long(36.5, 149.0, 3.5, 13.0, &[(33.0, 149.0), (0.0, 149.0)]),
        (Model::Wand, _) => round(54.0, 90.0, 4.8, &[(0.0, 90.0)]),

        (Model::Generic, Part::Trigger) => long(158.0, 33.0, 6.0, 10.0, &[(151.0, 34.0), (142.0, 25.0), (142.0, 3.0), (0.0, 3.0)]),
        (Model::Generic, Part::Stick) => round(52.0, 47.0, 11.5, &[(0.0, 47.0)]),
        (Model::Generic, Part::Grip) => long(34.0, 126.0, 4.0, 18.0, &[(33.0, 126.0), (0.0, 126.0)]),
        (Model::Generic, _) => round(52.0, 75.0, 5.0, &[(0.0, 75.0)]),
    }
}

/// Where the hand's letter stands on the handle.
pub fn letter(model: Model) -> Vec2 {
    match model {
        Model::Index => Vec2::new(41.0, 172.0),
        Model::Touch => Vec2::new(79.0, 176.0),
        Model::Wand => Vec2::new(54.0, 184.0),
        Model::Generic => Vec2::new(53.0, 176.0),
    }
}

/// The bodies, from back to front: whether it is behind the rest, and the outline.
struct Art {
    bodies: &'static [(bool, &'static str)],
    /// Thin lines, and controls that Underworld doesn't have.
    fine: &'static str,
    trigger: &'static str,
    grip: &'static str,
}

const INDEX: Art = Art {
    bodies: &[
        // The strap, and the arm that holds it.
        (true, "M99 37C126 46 146 76 146 112C146 164 98 208 20 208C11 208 6 203 8 198C9 193 15 192 22 192C82 192 128 158 128 112C128 86 116 68 102 62C94 56 91 38 99 37Z"),
        (true, "M66 26C78 32 88 39 97 42L108 65C94 66 82 66 68 60Z"),
        (false, "M20 70C24 112 24 156 25 192Q26 203 38 203Q49 203 51 192C56 156 64 116 65 70Z"),
        (false, "M73 45a36 36 0 01-72 0a36 36 0 0172 0Z"),
        // From the side.
        (true, "M177 24L191 17C193 10 203 10 204 18C204 26 194 46 186 62L181 60L192 31L181 35Z"),
        (false, "M164 43C163 62 160 78 156 95Q151 106 151 112Q153 119 160 120Q166 119 168 112C173 94 182 76 184 44Z"),
        (false, "M166 12Q168 8 170 12L185 43Q186 47 181 47Q168 46 157 40Q156 38 157 34Z"),
    ],
    // The track pad, the socket of the stick and the charging light.
    fine: "M29.500 38.500a8.500 8.500 0 0117-1.500L48 54a8.500 8.500 0 01-17 1.500ZM69.500 40a12.500 12.500 0 01-25 0a12.500 12.500 0 0125 0Z",
    trigger: "M161 21C157 26 153 31 151 36C153 39 157 39 160 39C163 34 163 27 161 21Z",
    grip: "M20.500 82C26 104 28 134 27 160Q23.500 157 23 150C23 126 22 102 20.500 82ZM166 48Q175 45 181 49C180 66 175 82 171 94Q164 95 160 92C164 78 166 62 166 48Z",
};

const TOUCH: Art = Art {
    bodies: &[
        (false, "M48 98C57 122 53 152 60 184Q65 206 79 207Q93 206 97 186C104 150 102 110 107 66Z"),
        (false, "M1 61C1 32 26 9 56 9C86 9 108 30 108 56C108 86 84 112 54 112C22 112 1 90 1 61Z"),
        // From the side: the handle, the head with its slanted face, and the stick.
        (true, "M182 23L188 13L193 19L187 27Z"),
        (true, "M190.500 8L198 19Q196 22.500 193 20.500L186 10.500Q187 6.500 190.500 8Z"),
        (false, "M168 54C162 74 164 92 170 108Q174 118 182 118Q190 118 194 108C200 92 200 72 200 55Z"),
        (false, "M168 11Q171 8 174 12L201 52Q203 58 197 59C184 58 172 54 159 48Q160 26 168 11Z"),
    ],
    fine: "M89.500 41a13.500 13.500 0 01-27 0a13.500 13.500 0 0127 0Z",
    trigger: "M165 18C160 25 154 32 150 39C152 44 156 47 160 47C164 39 166 28 165 18Z",
    grip: "M44 111Q51 111 55 107Q58 122 56 139Q51 141 45 138Q41 134 43 126Q41 116 44 111ZM171 61L186 66Q192 69 190 75Q187 81 181 79L168 74Z",
};

const WAND: Art = Art {
    bodies: &[
        // The sensors at the sides of the ring, the ring and the handle.
        (true, "M27 34L4 42Q1 44 1 48V64Q2 71 8 70L30 64ZM81 34L104 42Q107 44 107 48V64Q106 71 100 70L78 64Z"),
        (false, "M54 8C78 8 91 25 91 44C91 62 80 68 76 82C76 120 73 164 71 192Q69 207 54 207Q39 207 37 192C35 164 32 120 32 82C28 68 17 62 17 44C17 25 30 8 54 8ZM54 24a19 18 0 000 36a19 18 0 000-36Z"),
        (false, "M153 14L164 9L192 27Q195 30 195 42L193 76L189 112Q188 119 183 119Q179 119 178 112L176 92V66L179 52L181 45L174 38L166 37L156 22Z"),
    ],
    // The funnel of the ring, and the system button, which is SteamVR's.
    fine: "M54 14a29 27 0 010 54a29 27 0 010-54ZM54 24a19 18 0 000 36a19 18 0 000-36ZM59 142a5 5 0 01-10 0a5 5 0 0110 0ZM194.500 53Q198 60 193.500 72",
    trigger: "M179 53C175 57 171 60 167 62Q167 65 170 65Q175 65 177 67Z",
    grip: "M33.500 136Q39 138 39.500 142V156Q39 160 35.500 162ZM74.500 136Q69 138 68.500 142V156Q69 160 72.500 162ZM182 78a3.500 3.500 0 017 0V89a3.500 3.500 0 01-7 0Z",
};

const GENERIC: Art = Art {
    bodies: &[
        (false, "M30 88C34 122 32 158 35 188Q38 206 53 206Q68 206 71 188C74 158 72 122 76 88Z"),
        (false, "M95 54a43 45 0 01-86 0a43 45 0 0186 0Z"),
        (true, "M182 23L188 13L193 19L187 27Z"),
        (true, "M190.500 8L198 19Q196 22.500 193 20.500L186 10.500Q187 6.500 190.500 8Z"),
        (false, "M168 52C164 74 166 92 170 108Q174 118 181 118Q188 118 192 108C197 92 198 72 198 54Z"),
        (false, "M168 11Q171 8 174 12L200 50Q202 56 196 57C182 56 172 52 160 45Q161 26 168 11Z"),
    ],
    fine: "M66.500 47a14.500 14.500 0 01-29 0a14.500 14.500 0 0129 0Z",
    trigger: "M165 20C160 26 155 32 152 39C154 43 157 44 161 44C164 38 166 29 165 20Z",
    grip: "M32 108Q38 111 38 117V135Q38 141 33.500 144Q34 126 32 108ZM171 62L185 66Q190 69 188 74Q186 79 180 77L169 74Z",
};

/// By the end of its image id: `index-left`, or `index-left-trigger` and `-grip` for what lights
/// up. Those are white, to be tinted.
pub fn svg(id: &str) -> Option<String> {
    let mut id = id.split('-');
    let art = match id.next()? {
        "index" => &INDEX,
        "touch" => &TOUCH,
        "wand" => &WAND,
        "generic" => &GENERIC,
        _ => return None,
    };
    let left = match id.next()? {
        "left" => true,
        "right" => false,
        _ => return None,
    };
    let drawn = match id.next() {
        None => {
            let body = |(behind, d): &(bool, &str)| format!("<path d='{d}' fill='{}' stroke='{}'/>", if *behind { "#252d39" } else { "#36414f" }, if *behind { "#7f8fa3" } else { "#a9b8ca" });
            let bodies: String = art.bodies.iter().map(body).collect();
            format!("{bodies}<path d='{}' fill='#2b3441' stroke='#7f8fa3'/>", art.fine)
        }
        Some(part) => {
            let d = match part {
                "trigger" => art.trigger,
                "grip" => art.grip,
                _ => return None,
            };
            format!("<path d='{d}' fill='#fff' fill-opacity='0.45' stroke='#fff'/>")
        }
    };
    let (w, s) = (SIZE.x, SQUARE);
    let turn = if left { format!("translate({s} 0) scale(-1 1) ") } else { String::new() };
    Some(format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 {s} {s}'><g transform='{turn}translate({} 0)' fill-rule='evenodd' stroke-width='1.5' stroke-linecap='round' stroke-linejoin='round'>{drawn}</g></svg>",
        (s - w) * 0.5
    ))
}

pub fn id(model: Model, left: bool, part: &str) -> String {
    let model = match model {
        Model::Index => "index",
        Model::Touch => "touch",
        Model::Wand => "wand",
        Model::Generic => "generic",
    };
    format!("file:pad-{model}-{}{part}", if left { "left" } else { "right" })
}
