#version 460
#include "panel_curve.glsl"
// Debug composite (CaptureEyes): one quad layer, a unit quad (-1..1) transformed straight to
// the eye's clip space. Image v = 0 is the quad's top edge.

layout(push_constant, std430) uniform Push {
    mat4 mvp;
    vec4 uv;      // u scale, v scale, cylinder half-angle, unused
} pc;

layout(location = 0) out vec2 v_uv;

const vec2 QUAD[6] = vec2[](
    vec2(-1, -1), vec2(1, -1), vec2(1, 1),
    vec2(-1, -1), vec2(1, 1), vec2(-1, 1));

void main() {
    vec2 q = panel_uv_coord(QUAD[gl_VertexIndex % 6], gl_VertexIndex, pc.uv.z);
    v_uv = vec2(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5) * pc.uv.xy;
    gl_Position = pc.mvp * vec4(panel_vertex(q, pc.uv.z), 1.0);
}
