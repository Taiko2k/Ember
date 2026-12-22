#version 450
#extension GL_EXT_multiview : require
layout(push_constant) uniform Views {
    mat4 view_proj[2];
    vec4 eye[2];
} pc;
layout(set = 0, binding = 2, std140) uniform DrawParams {
    vec4 grid_color;
    vec4 grid_fade;    // start, end, power, half size
    vec4 grid_misc;    // floor y, cell, line width, eye height
    vec4 dither;
} dp;
layout(location = 0) out vec3 v_pos;
void main() {
    // Two triangles: 0 1 2, 2 1 3 over corners (-,-) (+,-) (-,+) (+,+)
    int ids[6] = int[6](0, 1, 2, 2, 1, 3);
    int i = ids[gl_VertexIndex];
    float h = dp.grid_fade.w;
    vec3 p = vec3((i & 1) != 0 ? h : -h, dp.grid_misc.x, (i & 2) != 0 ? h : -h);
    v_pos = p;
    gl_Position = pc.view_proj[gl_ViewIndex] * vec4(p, 1.0);
}
