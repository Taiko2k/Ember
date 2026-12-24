//! Numbers taken verbatim from CONCEPT/PLAN.md and CONCEPT/FEATURES.md.
//! Each constant names the item it comes from. Lengths in metres unless stated.

use glam::Vec3;

/// PLAN 6.4 / FEATURES 2.2: the base monitor's logical width maps to this many metres.
pub const BASE_WIDTH_M: f32 = 1.6;
/// FEATURES 1.5: default dashboard monitor in logical px.
pub const DEFAULT_BASE_LOGICAL: (f32, f32) = (1920.0, 1080.0);

/// PLAN 6.4: anchor is 1.2 m in front of the head at open (FEATURES 1.3 still says 1 m; PLAN wins, see README).
pub const ANCHOR_DISTANCE_DEFAULT: f32 = 1.2;
/// FEATURES 2.3: anchor distance range.
pub const ANCHOR_DISTANCE_MIN: f32 = 0.60;
pub const ANCHOR_DISTANCE_MAX: f32 = 1.90;
/// FEATURES 2.4: centre of the window row relative to the anchor.
pub const MAIN_AREA_OFFSET: Vec3 = Vec3::new(0.0, 0.16, -0.35);
/// The dashboard's pivot (the point placed at eye height and swung by the hand), in anchor coordinates.
/// It sits above the main area's centre, so the whole dashboard rests a little lower than eye level.
pub const PIVOT_RISE: f32 = 0.12;
pub const PIVOT_OFFSET: Vec3 = Vec3::new(0.0, 0.16 + PIVOT_RISE, -0.35);

/// FEATURES 2.13: window-scale slider.
pub const WINDOW_SCALE_MIN: f32 = 0.5;
pub const WINDOW_SCALE_MAX: f32 = 1.6;
pub const WINDOW_SCALE_STEP: f32 = 0.05;
pub const WINDOW_SCALE_DEFAULT: f32 = 0.8;

/// FEATURES 2.11: popup standoff in front of its parent window / on wrist docks.
pub const POPUP_OFFSET: f32 = 0.01;
pub const POPUP_OFFSET_WRIST: f32 = 0.003;

/// FEATURES 2.10: corner radius 3.5% of the shorter side, capped at 30 source (physical) pixels:
/// 15 logical px on the 2x monitor, the corner GNOME apps draw themselves.
pub const CORNER_RADIUS_FRACTION: f32 = 0.035;
pub const CORNER_RADIUS_CAP_SRC_PX: f32 = 30.0;

/// FEATURES 2.7: curve; default maximum half-angle of the row (open question PLAN 8 #1; safety clamp only).
pub const CURVE_MAX_HALF_ANGLE: f32 = 2.0;
/// FEATURES 2.7 / PLAN 3.4: three or more windows curve.
pub const CURVE_MIN_TILES: usize = 3;

/// Right edge of the Files shortcut column in the page's logical pixels.
pub const FILE_SHORTCUTS_RIGHT_PX: f32 = 64.0;

/// FEATURES 5.1
pub const DOCK_LONG_SIDE: f32 = 0.16;
pub const DOCK_STACK_START: f32 = 0.05;
pub const DOCK_GAP_EXTRA: f32 = 0.012;
/// FEATURES 5.2
pub const DOCK_SLIDER_WIDTH: f32 = 0.114;
pub const DOCK_SCALE_MIN: f32 = 0.5;
pub const DOCK_SCALE_MAX: f32 = 1.6;
/// ASSUMED (not in FEATURES): slider pill height, used for the stack gap and slider placement.
pub const DOCK_SLIDER_HEIGHT: f32 = 0.035;
/// FEATURES 5.3: send-back button diameter.
pub const DOCK_BACK_DIAMETER: f32 = 0.022;
/// Docked copies fade like the watch; below this opacity they take no input (ASSUMED).
pub const DOCK_MIN_INTERACTIVE_OPACITY: f32 = 0.3;

/// FEATURES 4.1
pub const GLOW_OUTLINE_OFFSET: f32 = 0.018;
pub const GLOW_CORNER_RADIUS: f32 = 0.0;
pub const GLOW_PICKUP_REACH: f32 = 0.080;
pub const GLOW_KEEP_REACH: f32 = 0.120;
/// FEATURES 4.3
pub const RESIZE_CORNER_ZONE: f32 = 0.060;
pub const RESIZE_TAP_MAX_SECS: f32 = 0.3;
pub const RESIZE_TAP_MAX_MOVE: f32 = 0.012;
/// FEATURES 4.4
pub const RESIZE_MIN_LOGICAL: (f32, f32) = (320.0, 200.0);
pub const RESIZE_MAX_WIDTH_FACTOR: f32 = 1.25;
pub const RESIZE_MAX_HEIGHT_FACTOR: f32 = 1.4;
/// FEATURES 4.6
pub const BUTTON_RADIUS: f32 = 0.020;
pub const BUTTON_HIT_RADIUS: f32 = 0.030;
pub const BUTTON_SPACING: f32 = 0.052;
/// FEATURES 4.7
pub const CLOSE_INSET_X: f32 = 0.004;
pub const CLOSE_UP: f32 = 0.030;
/// FEATURES 4.9
pub const DOCK_BUTTON_OUT: f32 = 0.018;
/// ASSUMED: unlock / mover distance below the bottom edge (FEATURES 4.10/4.11 say only "bottom centre").
pub const BOTTOM_BUTTON_DOWN: f32 = 0.018;

/// FEATURES 2.3
pub const DISTANCE_DEAD_ZONE: f32 = 0.2;
pub const DISTANCE_SPEED: f32 = 0.65;
pub const DISTANCE_MAX_DT: f32 = 0.05;
/// FEATURES 4.12
pub const DETACHED_DISTANCE_MIN: f32 = 0.35;
pub const DETACHED_DISTANCE_MAX: f32 = 4.0;
pub const DETACHED_SPEED: f32 = 0.9;
/// Gaze elevation beyond which the viewer counts as lying down (radians): the dashboard opens overhead.
pub const STEEP_GAZE: f32 = 60.0 * core::f32::consts::PI / 180.0;
/// FEATURES 3.14: mover elevation limit (radians).
pub const MOVER_MAX_ELEVATION: f32 = 65.0 * core::f32::consts::PI / 180.0;

/// PLAN 7: pending launch lifetime (seconds).
pub const PENDING_LAUNCH_SECS: f64 = 30.0;

/// FEATURES 4.1 / 2.23: glow stroke 9 mm wide, 70 mm long at the cursor; sRGB colour `#FF7A25`.
pub const GLOW_STROKE_WIDTH: f32 = 0.009;
pub const GLOW_LENGTH: f32 = 0.070;
pub const GLOW_COLOR: [u8; 3] = [0xFF, 0x7A, 0x25];
/// FEATURES 4.1 / 2.23: fade in 0.1 s, out 0.22 s.
pub const GLOW_FADE_IN_SECS: f32 = 0.10;
pub const GLOW_FADE_OUT_SECS: f32 = 0.22;
