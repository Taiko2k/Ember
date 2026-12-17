#version 460
#include "common.glsl"

layout(location = 0) in vec3 v_world;
layout(location = 1) in vec3 v_normal;
layout(location = 2) in vec2 v_ndc;
layout(location = 3) in vec2 v_local;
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
    } else if (pc.mode == MODE_WINDOW) {
        // Rounded-rectangle outline; only the depth write matters (colour writes are off).
        vec2 half_sz = pc.color.xy;
        float r = min(pc.color.z, min(half_sz.x, half_sz.y));
        vec2 q = abs(v_local * half_sz) - (half_sz - vec2(r));
        float sd = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
        if (sd > 0.0) discard;
        o_color = vec4(0.0);
    } else if (pc.mode == MODE_RING) {
        // Pointer ring, 12 mm outer diameter: light band 3.5..5 mm and a 1 mm centre dot, each
        // with a dark outline so it reads on white windows. pc.color.a = outer radius in mm.
        float d = length(v_local) * pc.color.a;
        float aa = max(fwidth(d), 1e-4);
        #define BAND(a, b) (clamp((d - (a)) / aa + 0.5, 0.0, 1.0) * clamp(((b) - d) / aa + 0.5, 0.0, 1.0))
        float light = max(BAND(3.5, 5.0), BAND(-1.0, 1.0));
        float dark = max(BAND(2.5, 6.0), BAND(-1.0, 1.7)) * 0.85;
        vec3 dark_c = vec3(0.01);
        float a = light + (1.0 - light) * dark;
        o_color = vec4(pc.color.rgb * light + dark_c * (1.0 - light) * dark, a);
    } else {
        o_color = vec4(pc.color.rgb, 1.0);   // opaque beams (premultiplied with alpha 1)
    }
}
