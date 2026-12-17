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
    uint mode;
} pc;

const uint MODE_SKY = 0u;
const uint MODE_FLOOR = 1u;
const uint MODE_CUBE = 2u;
