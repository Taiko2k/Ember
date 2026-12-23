#version 460
#include "mesh.glsl"

layout(location = 0) in vec3 v_pos;
layout(location = 1) in vec3 v_normal;
layout(location = 2) in vec4 v_color;
layout(location = 3) in float v_emissive;
layout(location = 4) flat in vec3 v_eye;

layout(location = 0) out vec4 o;   // premultiplied: the layer lies over the windows and the world

void main() {
    vec3 n = normalize(v_normal);
    vec4 c = shade(v_color, v_emissive, gl_FrontFacing ? n : -n, normalize(v_eye - v_pos));
    o = vec4(c.rgb * c.a, c.a);
}
