#version 460
#include "filter.glsl"

layout(location = 0) out vec4 o;   // RGBA16F, linear light

void main() {
    ivec2 f = ivec2(gl_FragCoord.xy);            // x: output column, y: intermediate row
    int k = pc.lim.x;
    float step = pc.rect.z / pc.outp.x;           // source px per output px
    float c = pc.rect.x + (float(f.x) + 0.5) * step + pc.misc.y;
    float s = (k == K_BILINEAR) ? 1.0 : max(step, 1.0);
    float r = support(k) * s;
    int row = clamp(int(pc.misc.x) + f.y, 0, pc.lim.z - 1);
    // Taps stay inside the window rect so neighbouring desktop pixels never bleed in.
    int lo = clamp(int(floor(pc.rect.x)), 0, pc.lim.y - 1);
    int hi = clamp(int(ceil(pc.rect.x + pc.rect.z)) - 1, lo, pc.lim.y - 1);
    int t0 = int(floor(c - r));
    int t1 = min(int(ceil(c + r)), t0 + MAX_TAPS);
    vec3 acc = vec3(0.0);
    float wsum = 0.0;
    for (int t = t0; t <= t1; t++) {
        float w = weight(k, float(t) + 0.5 - c, s);
        if (w == 0.0) continue;
        vec3 v = srgb_to_linear(texelFetch(src, ivec2(clamp(t, lo, hi), row), 0).rgb);
        acc += w * v;
        wsum += w;
    }
    o = vec4(acc / max(wsum, 1e-6), 1.0);
}
