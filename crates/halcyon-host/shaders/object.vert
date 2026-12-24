#version 460
#include "common.glsl"
// File objects in the lasers layer: a unit quad (-1..1), model = its pose scaled to the half size;
// colour.xy = the used part of the image, colour.z = opacity, colour.w = 1 if it writes depth. Image v = 0 is the quad's top edge.

layout(location = 0) out vec2 v_uv;
layout(location = 1) flat out vec3 v_end;

const vec2 QUAD[6] = vec2[](
    vec2(-1, -1), vec2(1, -1), vec2(1, 1),
    vec2(-1, -1), vec2(1, 1), vec2(-1, 1));

void main() {
    vec2 q = QUAD[gl_VertexIndex];
    v_uv = vec2(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5) * pc.color.xy;
    v_end = pc.color.xyz;
    gl_Position = frame.view_proj[gl_ViewIndex] * pc.model * vec4(q, 0.0, 1.0);
}
