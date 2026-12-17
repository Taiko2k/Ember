// Shared between scene.vert and scene.frag.
#extension GL_EXT_multiview : require

// One uniform block per frame. Index [gl_ViewIndex] selects the eye.
layout(set = 0, binding = 0, std140) uniform Frame {
    mat4 view_proj[2];
    mat4 inv_view_proj[2];
    vec4 cam_pos[2];
    vec4 light_dir;   // xyz: direction *towards* the light, normalized
    vec4 params;      // x: time in seconds
} frame;

layout(push_constant, std140) uniform Push {
    mat4 model;
    vec4 color;   // MODE_LASER: linear RGB + alpha
    uint mode;
} pc;

const uint MODE_SKY = 0u;
const uint MODE_FLOOR = 1u;
const uint MODE_LASER = 2u;  // unit cube (-1..1) scaled into a thin beam / dot, unlit
const uint MODE_RING = 3u;   // unit quad (-1..1, xy) scaled to the ring's outer radius; SDF ring
const uint MODE_WINDOW = 4u; // depth-only window rectangle in the lasers layer: model = quad -1..1 scaled to the half size; color.xy = half size (m), color.z = corner radius (m)
// The overlay pipeline (second projection layer, drawn over the window quads) writes
// premultiplied alpha; the scene pipeline writes opaque colour.
