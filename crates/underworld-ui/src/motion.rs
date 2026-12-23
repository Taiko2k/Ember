//! Small display-list helpers for motion.

use underworld_proto::display::Primitive;

/// Moves primitives vertically by `dy` px. Hit areas stay where they are.
pub(crate) fn shift_y(prims: &mut [Primitive], dy: f32) {
    for p in prims {
        match p {
            Primitive::Rect { rect, .. } | Primitive::PushClip { rect, .. } | Primitive::PushFade { rect, .. } | Primitive::Glass { rect, .. } => rect.y += dy,
            Primitive::Text(run) | Primitive::TextHalo { run, .. } => run.origin[1] += dy,
            Primitive::Image(image) | Primitive::ImageHalo { image, .. } => image.rect.y += dy,
            Primitive::Line { from, to, .. } => {
                from[1] += dy;
                to[1] += dy;
            }
            Primitive::PopClip | Primitive::InputRegion(_) => {}
        }
    }
}
