#version 460
#include "common.glsl"
// Hand tools in the lasers layer: model = turn, one scale for all axes, place.

layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_normal;
layout(location = 2) in vec4 a_color;
layout(location = 3) in float a_emissive;

layout(location = 0) out vec3 v_pos;
layout(location = 1) out vec3 v_normal;
layout(location = 2) out vec4 v_color;
layout(location = 3) out float v_emissive;
layout(location = 4) flat out vec3 v_eye;

void main() {
    vec4 p = pc.model * vec4(a_pos, 1.0);
    v_pos = p.xyz;
    v_normal = mat3(pc.model) * a_normal;
    v_color = a_color;
    v_emissive = a_emissive;
    v_eye = frame.cam_pos[gl_ViewIndex].xyz;
    gl_Position = frame.view_proj[gl_ViewIndex] * p;
}
