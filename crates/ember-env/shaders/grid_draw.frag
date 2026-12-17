#version 450
#extension GL_EXT_multiview : require
layout(push_constant) uniform Views {
    mat4 view_proj[2];
    vec4 eye[2];
} pc;
layout(set = 0, binding = 1) uniform sampler2D grid_tex;
layout(set = 0, binding = 2, std140) uniform DrawParams {
    vec4 grid_color;
    vec4 grid_fade;
    vec4 grid_misc;
    vec4 dither;
} dp;
layout(location = 0) in vec3 v_pos;
layout(location = 0) out vec4 o_color;

void main() {
    float h = dp.grid_fade.w;
    vec2 uv = (v_pos.xz + h) / (2.0 * h);
    // Baked coverage with full mip chain + anisotropic filtering: no shimmer at grazing angles.
    float cov = texture(grid_tex, uv).r;
    float dist = length(v_pos.xz - pc.eye[gl_ViewIndex].xz);
    float t = clamp((dist - dp.grid_fade.x) / max(dp.grid_fade.y - dp.grid_fade.x, 1e-3), 0.0, 1.0);
    float fade = pow(1.0 - t, dp.grid_fade.z);
    float a = cov * dp.grid_color.a * fade;
    if (a < 1.0 / 1024.0) discard; // only line pixels write depth
    o_color = vec4(dp.grid_color.rgb * a, a); // premultiplied
}
