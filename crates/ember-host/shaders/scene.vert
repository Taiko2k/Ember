#version 460
#include "common.glsl"
#include "panel_curve.glsl"

// No vertex buffers: geometry comes from gl_VertexIndex.
//   MODE_LASER   : 36 vertices, unit cube
//   MODE_RING / MODE_OCCLUDER : 6 vertices, unit quad

layout(location = 0) out vec2 v_local;

const vec2 QUAD[6] = vec2[](
    vec2(-1, -1), vec2(1, -1), vec2(1, 1),
    vec2(-1, -1), vec2(1, 1), vec2(-1, 1));

const vec3 FACE_N[6] = vec3[](
    vec3(1, 0, 0), vec3(-1, 0, 0), vec3(0, 1, 0),
    vec3(0, -1, 0), vec3(0, 0, 1), vec3(0, 0, -1));
const vec3 FACE_U[6] = vec3[](
    vec3(0, 0, -1), vec3(0, 0, 1), vec3(1, 0, 0),
    vec3(1, 0, 0), vec3(1, 0, 0), vec3(-1, 0, 0));

void main() {
    uint vi = gl_ViewIndex;
    if (pc.mode == MODE_LASER) {
        uint face = uint(gl_VertexIndex) / 6u;
        vec2 c = QUAD[uint(gl_VertexIndex) % 6u];
        vec3 n = FACE_N[face];
        vec3 u = FACE_U[face];
        vec3 local = n + c.x * u + c.y * cross(n, u);
        v_local = vec2(0);
        gl_Position = frame.view_proj[vi] * (pc.model * vec4(local, 1.0));
    } else {
        float half_angle = pc.mode == MODE_OCCLUDER ? pc.color.w : (pc.mode == MODE_BORDER ? pc.extra.z : 0.0);
        vec2 q = panel_uv_coord(QUAD[gl_VertexIndex % 6], gl_VertexIndex, half_angle);
        v_local = q;
        gl_Position = frame.view_proj[vi] * (pc.model * vec4(panel_vertex(q, half_angle), 1.0));
    }
}
