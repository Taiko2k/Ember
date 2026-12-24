//! The controller of the control legend, simplified to what a thumb finds: a dial with the stick and
//! the buttons, the trigger as an arc above it and the grip as one below. All of it is for the right
//! hand; the left one is the mirror image.

use glam::Vec2;

use crate::legend::{Model, Pad, Part};

/// Of the dial, px. All places are from its centre.
pub const DIAL: f32 = 70.0;
/// The arcs: how far from the centre, how thick, and the cosine and sine of where they end.
const ARC: f32 = DIAL + 12.0;
const THICK: f32 = 13.0;
const END: Vec2 = Vec2::new(0.559_193, 0.829_038);

/// Where the stick and the buttons are on a dial that has all of them, and their radius: the stick
/// towards the middle of the legend, the buttons towards their texts. This is the only place that
/// says so: with the other sign for each x they change sides.
const STICK: (Vec2, f32) = (Vec2::new(-20.0, -33.0), 23.0);
const HIGH: (Vec2, f32) = (Vec2::new(36.0, 9.0), 13.0);
const LOW: (Vec2, f32) = (Vec2::new(9.0, 31.0), 13.0);
const MENU: (Vec2, f32) = (Vec2::new(-22.0, 49.0), 8.5);

/// The centre and the radius of a round control; none for the trigger and the grip, which are arcs.
pub fn round(pad: Pad, part: Part) -> Option<(Vec2, f32)> {
    let middle = |y, r| (Vec2::new(0.0, y), r);
    Some(match (pad.model, part) {
        (_, Part::Trigger | Part::Grip) => return None,
        (Model::Index | Model::Touch, Part::Stick) => STICK,
        (_, Part::High) => HIGH,
        (_, Part::Low) => LOW,
        (Model::Index | Model::Touch, Part::Menu) => MENU,
        // The wand has it above its pad.
        (Model::Wand, Part::Menu) => middle(-44.0, 9.0),
        (Model::Wand, Part::Stick) => middle(16.0, 32.0),
        (Model::Generic, Part::Stick) => middle(-10.0, 32.0),
        (Model::Generic, Part::Menu) => middle(44.0, 9.0),
    })
}

/// Half the size of an arc's box, and how far its centre is above or below the dial's.
pub fn arc() -> (Vec2, f32) {
    let (top, bottom) = (ARC + THICK * 0.5, ARC * END.y - THICK * 0.5);
    (Vec2::new(ARC * END.x + THICK * 0.5, (top - bottom) * 0.5), (top + bottom) * 0.5)
}

/// Where the line of an arc begins, below or above the centre for the grip and the trigger.
pub fn arc_end() -> Vec2 {
    Vec2::new(ARC * END.x + THICK * 0.5 + 2.5, ARC * END.y)
}

/// Images are fitted into a square: half of this one, with the arc in its middle.
pub const HALF: f32 = 54.0;

/// How an arc is drawn: all of it, or what is inside its outline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Band {
    All,
    /// Within a thin outline, and within a strong one.
    Idle,
    Active,
}

pub fn id(part: Part, band: Band) -> String {
    let part = if part == Part::Grip { "grip" } else { "trigger" };
    format!("file:pad-{part}{}", match band {
        Band::All => "",
        Band::Idle => "-idle",
        Band::Active => "-active",
    })
}

/// By the end of its image id. They are white, to be tinted.
pub fn svg(id: &str) -> Option<String> {
    let (part, band) = id.split_once('-').unwrap_or((id, ""));
    let way = match part {
        "trigger" => -1.0,
        "grip" => 1.0,
        _ => return None,
    };
    let width = match band {
        "" => THICK,
        "idle" => THICK - 2.0 * super::THIN,
        "active" => THICK - 2.0 * super::STRONG,
        _ => return None,
    };
    let (x, y, middle) = (ARC * END.x, ARC * END.y * way, arc().1 * way);
    Some(format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='{} {} {} {}'><path d='M{} {y}A{ARC} {ARC} 0 0 {} {x} {y}' fill='none' stroke='#fff' stroke-width='{width}' stroke-linecap='round'/></svg>",
        -HALF, middle - HALF, 2.0 * HALF, 2.0 * HALF, -x, if way < 0.0 { 1 } else { 0 },
    ))
}
