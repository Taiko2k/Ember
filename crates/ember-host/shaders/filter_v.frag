#version 460
#include "filter.glsl"

layout(location = 0) out vec4 o;   // *_SRGB attachment: premultiplied, linear in, encoded by HW

float sd_round_rect(vec2 p, vec2 half_size, float r) {
    vec2 q = abs(p) - half_size + vec2(r);
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

void main() {
    vec2 frag = gl_FragCoord.xy;                  // target image px
    float border = pc.outp.z;
    vec2 size = pc.outp.xy;
    // Coverage of the content rectangle (rounded corners), anti-aliased over one pixel.
    float sd = sd_round_rect(frag - (vec2(border) + 0.5 * size), 0.5 * size, pc.outp.w);
    float cov = clamp(0.5 - sd, 0.0, 1.0);
    if (cov <= 0.0) {
        o = vec4(0.0);
        return;
    }
    ivec2 p = clamp(ivec2(floor(frag - vec2(border))), ivec2(0), ivec2(size) - 1);
    int k = pc.lim.x;
    float step = pc.rect.w / size.y;
    float c = pc.rect.y + (float(p.y) + 0.5) * step + pc.misc.z;
    float s = (k == K_BILINEAR) ? 1.0 : max(step, 1.0);
    float r = support(k) * s;
    int base = int(pc.misc.x);
    int lo = clamp(int(floor(pc.rect.y)), base, base + pc.lim.w - 1);
    int hi = clamp(int(ceil(pc.rect.y + pc.rect.w)) - 1, lo, base + pc.lim.w - 1);
    int t0 = int(floor(c - r));
    int t1 = min(int(ceil(c + r)), t0 + MAX_TAPS);
    vec3 acc = vec3(0.0);
    float wsum = 0.0;
    for (int t = t0; t <= t1; t++) {
        float w = weight(k, float(t) + 0.5 - c, s);
        if (w == 0.0) continue;
        acc += w * texelFetch(src, ivec2(p.x, clamp(t, lo, hi) - base), 0).rgb;
        wsum += w;
    }
    vec3 rgb = clamp(acc / max(wsum, 1e-6), 0.0, 1.0);   // negative lobes can undershoot
    o = vec4(rgb * cov, cov) * pc.misc.w;
}
