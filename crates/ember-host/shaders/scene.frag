#version 460
#include "common.glsl"

layout(location = 0) in vec2 v_local;
layout(location = 0) out vec4 o_color;   // premultiplied, linear; the swapchain is *_SRGB

void main() {
    if (pc.mode == MODE_OCCLUDER) {
        // Rounded rectangle; only the depth write matters (colour writes are off).
        vec2 half_sz = pc.color.xy;
        float r = min(pc.color.z, min(half_sz.x, half_sz.y));
        vec2 q = abs(v_local * half_sz) - (half_sz - vec2(r));
        float sd = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
        if (sd > 0.0) discard;
        o_color = vec4(0.0);
    } else if (pc.mode == MODE_BORDER) {
        vec2 h = pc.extra.xy;
        vec2 p = v_local * (h + vec2(BORDER_MARGIN));   // metres, x = arc length
        // Square-cornered outline: distance to the rectangle's edge.
        vec2 q = abs(p) - h;
        float d = abs(length(max(q, 0.0)) + min(max(q.x, q.y), 0.0));
        // Soft border: 2.5 mm core, falling off over ~8 mm.
        float a = (0.8 * (1.0 - smoothstep(0.0012, 0.0045, d)) + 0.35 * (1.0 - smoothstep(0.0, 0.010, d))) * pc.glow.w;
        if (pc.glow.y > 0.0 && pc.extra.w > 0.0) {
            // Position along the outline, as border.rs perimeter_param (bottom, right, top, left).
            vec2 c = clamp(p, -h, h);
            vec2 e = h - abs(c);
            float s;
            if (e.x < e.y) s = c.x > 0.0 ? 2.0 * h.x + (c.y + h.y) : 4.0 * h.x + 2.0 * h.y + (h.y - c.y);
            else s = c.y > 0.0 ? 2.0 * h.x + 2.0 * h.y + (h.x - c.x) : c.x + h.x;
            float len = 4.0 * (h.x + h.y);
            float ds = abs(s - pc.glow.x);
            ds = min(ds, len - ds);
            float along = 1.0 - smoothstep(0.0, 0.5 * pc.glow.y, ds);
            float across = 1.0 - smoothstep(0.35 * pc.glow.z, 0.8 * pc.glow.z, d);
            a = max(a, pc.extra.w * along * across);
        }
        a = clamp(a, 0.0, 1.0);
        o_color = vec4(pc.color.rgb * a, a);   // premultiplied
    } else if (pc.mode == MODE_BUTTON) {
        // Dark glass disc (radius 16 mm) with a thin rim and a white glyph; amber when pointed at.
        // The glyph is drawn in the 24-unit icon box of ember-ui's `icon:close` / `icon:minimize`
        // (2-unit stroke, round caps), the box being 20 mm wide.
        const float R = 0.016;
        const float U = 0.020 / 24.0;
        vec2 p = v_local * pc.extra.w;
        float r = length(p);
        float aa = max(fwidth(r), 1e-5);
        float hov = pc.extra.y;
        float disc = clamp((R - r) / aa + 0.5, 0.0, 1.0);
        float rim = disc * (1.0 - clamp((R - 0.0012 - r) / aa + 0.5, 0.0, 1.0));
        vec2 g = p / U;
        float d;
        if (pc.extra.x < 0.5) {
            vec2 a = abs(g);
            // both diagonals fold onto the one from the centre to (6, 6) in the first quadrant
            vec2 q = vec2(a.x, a.y);
            vec2 e = vec2(1.0, 1.0) / sqrt(2.0);
            float t = clamp(dot(q, e), 0.0, 6.0 * sqrt(2.0));
            d = length(q - e * t);
        } else {
            vec2 q = vec2(max(abs(g.x) - 6.0, 0.0), g.y);
            d = length(q);
        }
        float glyph = clamp(0.5 - (d - 1.0) * U / aa, 0.0, 1.0);
        float halo = hov * 0.45 * (1.0 - smoothstep(R, R + 0.009, r));
        vec3 amber = pc.color.rgb;
        vec4 c = vec4(amber * halo, halo);
        vec4 glass = vec4(vec3(0.012, 0.014, 0.020) * 0.82, 0.82) * disc;
        c = c * (1.0 - glass.a) + glass;
        float ra = rim * mix(0.30, 1.0, hov);
        c = c * (1.0 - ra) + vec4(mix(vec3(0.7), amber, hov) * ra, ra);
        c = c * (1.0 - glyph) + vec4(mix(vec3(1.0), amber, hov) * glyph, glyph);
        o_color = c * pc.color.a;
    } else if (pc.mode == MODE_RING) {
        // Pointer ring, 12 mm outer diameter: light band 3.5..5 mm and a 1 mm centre dot, each
        // with a dark outline so it reads on white windows.
        float d = length(v_local) * pc.color.a;
        float aa = max(fwidth(d), 1e-4);
        #define BAND(a, b) (clamp((d - (a)) / aa + 0.5, 0.0, 1.0) * clamp(((b) - d) / aa + 0.5, 0.0, 1.0))
        float light = max(BAND(3.5, 5.0), BAND(-1.0, 1.0));
        float dark = max(BAND(2.5, 6.0), BAND(-1.0, 1.7)) * 0.85;
        float a = light + (1.0 - light) * dark;
        o_color = vec4(pc.color.rgb * light + vec3(0.01) * (1.0 - light) * dark, a);
    } else {
        o_color = vec4(pc.color.rgb, 1.0);   // opaque beams
    }
}
