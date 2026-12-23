#version 460
#include "common.glsl"
#include "panel_curve.glsl"

// No vertex buffers: geometry comes from gl_VertexIndex.
//   MODE_LASER   : 6 vertices, a ribbon facing the eye
//   the rest     : 6 vertices, unit quad (more when the panel is curved)

layout(location = 0) out vec2 v_local;

const vec2 QUAD[6] = vec2[](
    vec2(-1, -1), vec2(1, -1), vec2(1, 1),
    vec2(-1, -1), vec2(1, 1), vec2(-1, 1));

void main() {
    uint vi = gl_ViewIndex;
    if (pc.mode == MODE_LASER) {
        vec2 q = QUAD[gl_VertexIndex % 6];
        vec3 centre = (pc.model * vec4(0.0, 0.0, q.y, 1.0)).xyz;
        vec3 axis = normalize(pc.model[2].xyz);
        vec3 to_eye = frame.cam_pos[vi].xyz - centre;
        vec3 side = cross(axis, to_eye);
        float len = length(side);
        side = len > 1e-5 ? side / len : normalize(pc.model[0].xyz);
        // Half width: thin at the hand, and never thinner than about a pixel far away.
        float half_width = max(0.0024, 0.0018 * length(to_eye));
        v_local = vec2(q.x, q.y * 0.5 + 0.5);   // y: 1 at the hand, 0 at the far end
        gl_Position = frame.view_proj[vi] * vec4(centre + side * q.x * half_width, 1.0);
    } else {
        float half_angle = pc.mode == MODE_OCCLUDER ? pc.color.w : (pc.mode == MODE_BORDER ? pc.extra.z : 0.0);
        vec2 q = panel_uv_coord(QUAD[gl_VertexIndex % 6], gl_VertexIndex, half_angle);
        v_local = q;
        gl_Position = frame.view_proj[vi] * (pc.model * vec4(panel_vertex(q, half_angle), 1.0));
    }
}
