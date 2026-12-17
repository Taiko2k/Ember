#version 460
#include "common.glsl"

layout(location = 0) in vec3 v_world;
layout(location = 1) in vec3 v_normal;
layout(location = 2) in vec2 v_ndc;
layout(location = 0) out vec4 o_color;   // linear; the swapchain is *_SRGB

vec3 sky(vec3 dir) {
    vec3 zenith = vec3(0.05, 0.12, 0.35);
    vec3 horizon = vec3(0.55, 0.65, 0.85);
    vec3 ground = vec3(0.08, 0.07, 0.07);
    float y = dir.y;
    vec3 c = y > 0.0 ? mix(horizon, zenith, pow(y, 0.5)) : mix(horizon, ground, pow(-y, 0.4));
    float sun = max(dot(dir, frame.light_dir.xyz), 0.0);
    c += vec3(1.0, 0.85, 0.6) * (pow(sun, 800.0) * 4.0 + pow(sun, 8.0) * 0.15);
    return c;
}

// Anti-aliased grid line intensity for coordinate `p` with cell size `cell`.
float grid(vec2 p, float cell, float width_px) {
    vec2 g = p / cell;
    vec2 d = abs(fract(g - 0.5) - 0.5) / fwidth(g);
    return 1.0 - clamp(min(d.x, d.y) - width_px * 0.5 + 0.5, 0.0, 1.0);
}

void main() {
    uint vi = gl_ViewIndex;
    if (pc.mode == MODE_SKY) {
        vec4 far = frame.inv_view_proj[vi] * vec4(v_ndc, 1.0, 1.0);
        vec3 dir = normalize(far.xyz / far.w - frame.cam_pos[vi].xyz);
        o_color = vec4(sky(dir), 1.0);
    } else if (pc.mode == MODE_FLOOR) {
        vec2 p = v_world.xz;
        float major = grid(p, 1.0, 1.5);
        float minor = grid(p, 0.25, 1.0) * 0.35;
        float dist = length(v_world - frame.cam_pos[vi].xyz);
        float fade = exp(-dist * 0.06);
        vec3 base = vec3(0.10, 0.11, 0.13);
        vec3 line = vec3(0.35, 0.75, 1.0);
        vec3 c = mix(base, line, max(major, minor) * fade);
        // fade into the sky's horizon colour far away
        vec3 dir = normalize(v_world - frame.cam_pos[vi].xyz);
        c = mix(sky(dir), c, clamp(fade * 1.5, 0.0, 1.0));
        o_color = vec4(c, 1.0);
    } else {
        vec3 n = normalize(v_normal);
        vec3 albedo = abs(n) * 0.6 + 0.25;  // each face pair has its own tint
        float lambert = max(dot(n, frame.light_dir.xyz), 0.0);
        vec3 view = normalize(frame.cam_pos[vi].xyz - v_world);
        vec3 h = normalize(view + frame.light_dir.xyz);
        float spec = pow(max(dot(n, h), 0.0), 64.0) * 0.5;
        float hemi = 0.5 + 0.5 * n.y;   // cheap sky/ground ambient
        vec3 c = albedo * (lambert * vec3(1.0, 0.95, 0.85) + mix(vec3(0.05), vec3(0.18, 0.2, 0.28), hemi)) + spec;
        o_color = vec4(c, 1.0);
    }
}
