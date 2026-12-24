//! What the crop gizmo is set to do with its picture, what follows from that, and what it says about
//! it before it is done. Only values: no drawing, no files.

use super::area::{Area, Turn};

/// What can be written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
    WebP,
    Jxl,
}

impl Format {
    pub const ALL: [Self; 4] = [Self::Png, Self::Jpeg, Self::WebP, Self::Jxl];

    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::WebP => "WebP",
            Self::Jxl => "JXL",
        }
    }

    /// Of file names; the usual one comes first.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Png => &["png"],
            Self::Jpeg => &["jpg", "jpeg", "jpe", "jfif"],
            Self::WebP => &["webp"],
            Self::Jxl => &["jxl"],
        }
    }

    /// As it is remembered.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.label().eq_ignore_ascii_case(name.trim()))
    }
}

/// What matters about the picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    /// Its format, if that can be written.
    pub own: Option<Format>,
    /// Something of it is not opaque.
    pub clear: bool,
    /// It has more pictures than the first one.
    pub moving: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wish {
    /// The part to keep of the turned picture; none: all of it, as cropping is off.
    pub part: Option<Area>,
    pub turn: Turn,
    pub format: Format,
}

/// How it is done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// The very same bytes.
    Copy,
    /// A JPEG as it is inside a JPEG XL, from which it can be taken out again.
    Pack,
    /// And back.
    Unpack,
    /// Its pixels are written anew.
    Pixels,
}

impl Wish {
    pub fn way(&self, own: Option<Format>) -> Way {
        match (own, self.format) {
            _ if self.part.is_some() || self.turn != Turn::NONE => Way::Pixels,
            (Some(a), b) if a == b => Way::Copy,
            (Some(Format::Jpeg), Format::Jxl) => Way::Pack,
            (Some(Format::Jxl), Format::Jpeg) => Way::Unpack,
            _ => Way::Pixels,
        }
    }

    /// On the button.
    pub fn verb(&self, own: Option<Format>) -> &'static str {
        match self.way(own) {
            _ if self.part.is_some() => "Crop",
            Way::Copy => "Copy",
            _ if own != Some(self.format) => "Convert",
            _ if self.turn.flips_only() => "Flip",
            _ => "Rotate",
        }
    }

    pub fn doing(&self, own: Option<Format>) -> &'static str {
        match self.verb(own) {
            "Crop" => "Cropping",
            "Copy" => "Copying",
            "Convert" => "Converting",
            _ => "Turning",
        }
    }

    /// Behind the name of the file.
    pub fn suffix(&self) -> &'static str {
        match self.turn {
            _ if self.part.is_some() => " crop",
            Turn::NONE => "",
            t if t.flips_only() => " flipped",
            _ => " rotated",
        }
    }

    /// The hint is a warning.
    pub fn loses(&self, facts: &Facts) -> bool {
        !matches!(self.way(facts.own), Way::Copy | Way::Pack) && !self.hint(facts).is_empty()
    }

    /// What the user should know before it is done.
    pub fn hint(&self, facts: &Facts) -> &'static str {
        match self.way(facts.own) {
            Way::Copy => "An exact copy of the file",
            Way::Pack => "Without any loss",
            _ if facts.clear && self.format == Format::Jpeg && facts.moving => "First picture only, on white",
            _ if facts.clear && self.format == Format::Jpeg => "Clear parts become white",
            _ if facts.moving => "Only its first picture",
            _ => "",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PART: Area = Area { x: 0, y: 0, w: 9, h: 9 };

    fn wish(part: bool, turn: Turn, format: Format) -> Wish {
        Wish { part: part.then_some(PART), turn, format }
    }

    #[test]
    fn the_button_says_what_will_happen() {
        use Format::*;
        for (part, turn, own, to, verb, suffix, way) in [
            (true, Turn::NONE, Some(Png), Png, "Crop", " crop", Way::Pixels),
            (true, Turn::LEFT, Some(Jpeg), Jxl, "Crop", " crop", Way::Pixels),
            (false, Turn::NONE, Some(Png), Png, "Copy", "", Way::Copy),
            (false, Turn::NONE, Some(Png), Jpeg, "Convert", "", Way::Pixels),
            (false, Turn::NONE, None, Png, "Convert", "", Way::Pixels),
            (false, Turn::NONE, Some(Jpeg), Jxl, "Convert", "", Way::Pack),
            (false, Turn::NONE, Some(Jxl), Jpeg, "Convert", "", Way::Unpack),
            (false, Turn::LEFT, Some(Jpeg), Jpeg, "Rotate", " rotated", Way::Pixels),
            (false, Turn::LEFT, Some(Jpeg), Jxl, "Convert", " rotated", Way::Pixels),
            (false, Turn::FLIP, Some(Jpeg), Jpeg, "Flip", " flipped", Way::Pixels),
        ] {
            let w = wish(part, turn, to);
            assert_eq!((w.verb(own), w.suffix(), w.way(own)), (verb, suffix, way), "{w:?}");
        }
    }

    #[test]
    fn what_gets_lost_is_said_before() {
        let facts = |clear, moving| Facts { own: Some(Format::Png), clear, moving };
        assert_eq!(wish(true, Turn::NONE, Format::Jpeg).hint(&facts(true, false)), "Clear parts become white");
        assert_eq!(wish(true, Turn::NONE, Format::Png).hint(&facts(true, false)), "");
        assert_eq!(wish(true, Turn::NONE, Format::Png).hint(&facts(false, true)), "Only its first picture");
        assert_eq!(wish(false, Turn::NONE, Format::Png).hint(&facts(true, true)), "An exact copy of the file");
    }

    #[test]
    fn formats_are_remembered_by_name() {
        assert!(Format::ALL.into_iter().all(|f| Format::named(f.label()) == Some(f)));
        assert_eq!(Format::named("Original"), None);
    }
}
