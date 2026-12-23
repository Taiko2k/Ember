// Shared by scene.vert and scene.frag: the lasers layer (second projection layer, drawn over
// the window quads). Multiview: gl_ViewIndex selects the eye.
#extension GL_EXT_multiview : require

layout(set = 0, binding = 0, std140) uniform Frame {
    mat4 view_proj[2];
    vec4 cam_pos[2];
} frame;

layout(push_constant, std140) uniform Push {
    mat4 model;
    vec4 color;
    uint mode;
    vec4 extra;    // MODE_BORDER: outline half size (m), cylinder half-angle, unused
} pc;

// MODE_LASER : ribbon along the model's z axis (-1 = far end) that turns to face each eye;
//              colour = linear RGB, colour.a = strength left at the far end.
// MODE_BACKDROP: soft dark ellipse behind the dashboard, over the sky; colour.a = opacity.
// MODE_RING  : unit quad (-1..1, xy) scaled to the ring's outer radius; a soft dot;
//              colour.a = outer radius in mm.
// MODE_OCCLUDER: depth-only window rectangle; model = quad scaled to the half size;
//              colour.xy = half size (m), colour.z = corner radius (m).
const uint MODE_LASER = 2u;
const uint MODE_RING = 3u;
// MODE_BORDER: window slot outline (FEATURES 2.23) in a quad around the outline;
//              colour = linear RGB + opacity; extra as above.
const uint MODE_OCCLUDER = 4u;
const uint MODE_BORDER = 5u;
// MODE_BUTTON: window button (FEATURES 4.6): flat quad of half size extra.w (m), disc + glyph SDF;
//              colour.rgb = amber (linear), colour.a = fade; extra.x = glyph (0 close, 1 minimize),
//              extra.y = pointed at (0..1).
const uint MODE_BUTTON = 6u;
const uint MODE_BACKDROP = 7u;
const float BORDER_MARGIN = 0.03;   // quad extends this far (m) past the outline
