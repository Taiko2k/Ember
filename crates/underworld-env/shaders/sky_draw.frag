#version 450
#extension GL_EXT_multiview : require
layout(push_constant) uniform Views {
    mat4 view_proj[2];
    vec4 eye[2];
} pc;
layout(set = 0, binding = 0) uniform sampler2D sky_tex;
layout(set = 0, binding = 2, std140) uniform DrawParams {
    vec4 grid_color;   // rgb linear, a = peak opacity (already * grid_opacity)
    vec4 grid_fade;    // fade start, fade end, fade power, half size (m)
    vec4 grid_misc;    // floor y, cell, line width, eye height
    vec4 dither;       // x: 0 none, 1 dither in sRGB domain, 2 linear unorm; y: quantization steps
} dp;
layout(location = 0) in vec4 v_world;
layout(location = 0) out vec4 o_color;

const float PI = 3.14159265358979;

float hash12(vec2 p) {
    vec3 p3 = fract(vec3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}
vec3 to_srgb(vec3 c) {
    return mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, step(0.0031308, c));
}
vec3 to_linear(vec3 c) {
    return mix(c / 12.92, pow((c + 0.055) / 1.055, vec3(2.4)), step(0.04045, c));
}

void main() {
    vec3 d = normalize(v_world.xyz / v_world.w - pc.eye[gl_ViewIndex].xyz);
    float u = 0.5 + atan(d.x, -d.z) / (2.0 * PI);
    float v = 0.5 - asin(clamp(d.y, -1.0, 1.0)) / PI;
    vec3 c = textureLod(sky_tex, vec2(u, v), 0.0).rgb;

    // Triangular-PDF dither of +-1 output step, static per pixel.
    vec2 fc = gl_FragCoord.xy + float(gl_ViewIndex) * vec2(37.0, 17.0);
    float n = hash12(fc) + hash12(fc + 71.3) - 1.0;
    if (dp.dither.x > 0.5 && dp.dither.x < 1.5) {
        c = to_linear(max(to_srgb(c) + n / dp.dither.y, 0.0));
    } else if (dp.dither.x > 1.5) {
        c = max(c + n / dp.dither.y, 0.0);
    }
    o_color = vec4(c, 1.0);
}
