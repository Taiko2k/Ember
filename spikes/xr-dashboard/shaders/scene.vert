#version 460
#include "common.glsl"

// No vertex buffers: every primitive is generated from gl_VertexIndex.
//   MODE_SKY   : 3 vertices, full-screen triangle
//   MODE_FLOOR : 6 vertices, 100 m x 100 m quad at y = 0
//   MODE_LASER : 36 vertices, unit cube (-1..1) transformed by pc.model (beam / hit dot)

layout(location = 0) out vec3 v_world;
layout(location = 1) out vec3 v_normal;
layout(location = 2) out vec2 v_ndc;
layout(location = 3) out vec2 v_local;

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
    v_local = vec2(0);
    if (pc.mode == MODE_SKY) {
        vec2 p = vec2((gl_VertexIndex << 1) & 2, gl_VertexIndex & 2) * 2.0 - 1.0;
        v_ndc = p;
        v_world = vec3(0);
        v_normal = vec3(0, 1, 0);
        gl_Position = vec4(p, 1.0, 1.0);
    } else if (pc.mode == MODE_FLOOR) {
        vec2 q = QUAD[gl_VertexIndex] * 50.0;
        vec3 w = vec3(q.x, 0.0, q.y);
        v_world = w;
        v_normal = vec3(0, 1, 0);
        v_ndc = vec2(0);
        gl_Position = frame.view_proj[vi] * vec4(w, 1.0);
    } else if (pc.mode == MODE_RING || pc.mode == MODE_WINDOW) {
        vec2 q = QUAD[gl_VertexIndex];
        vec4 w = pc.model * vec4(q, 0.0, 1.0);
        v_local = q;
        v_world = w.xyz;
        v_normal = vec3(0, 0, 1);
        v_ndc = vec2(0);
        gl_Position = frame.view_proj[vi] * w;
    } else {
        uint face = uint(gl_VertexIndex) / 6u;
        vec2 c = QUAD[uint(gl_VertexIndex) % 6u];
        vec3 n = FACE_N[face];
        vec3 u = FACE_U[face];
        vec3 v = cross(n, u);
        vec3 local = n + c.x * u + c.y * v;
        vec4 w = pc.model * vec4(local, 1.0);
        v_world = w.xyz;
        v_normal = normalize(mat3(pc.model) * n);
        v_ndc = vec2(0);
        gl_Position = frame.view_proj[vi] * w;
    }
}
