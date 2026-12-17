// Shared by filter_h.frag / filter_v.frag: separable resampling kernels.
// Pass 1 (horizontal) reads the sRGB-encoded stream copy, decodes to linear light, filters
// rows into an RGBA16F intermediate (out_w x source rows). Pass 2 (vertical) filters columns,
// adds the window's coverage alpha (rounded rect, transparent border), premultiplies and
// writes an *_SRGB attachment (the hardware re-encodes).

layout(set = 0, binding = 0) uniform sampler2D src;

layout(push_constant, std430) uniform Push {
    vec4 rect;    // source rect in stream px: x, y, w, h
    vec4 outp;    // content size in output px (w, h), border px, corner radius (output px)
    vec4 misc;    // x: first stream row held in the intermediate, y/z: phase (src px), w: window opacity
    ivec4 lim;    // x: kernel, y: stream width, z: stream height, w: intermediate rows
} pc;

const int K_BILINEAR = 0; // single bilinear tap: what the runtime does with an unfiltered texture
const int K_BOX = 1;      // exact area average
const int K_TENT = 2;     // triangle, support 1 (scaled)
const int K_MITCHELL = 3; // Mitchell-Netravali B = C = 1/3, support 2 (scaled)
const int K_LANCZOS2 = 4;
const int K_LANCZOS3 = 5;
const int MAX_TAPS = 96;

const float PI = 3.14159265358979;

float sinc(float x) {
    if (abs(x) < 1e-5) return 1.0;
    float p = PI * x;
    return sin(p) / p;
}

float mitchell(float x) {
    const float B = 1.0 / 3.0;
    const float C = 1.0 / 3.0;
    x = abs(x);
    float x2 = x * x;
    float x3 = x2 * x;
    if (x < 1.0) {
        return ((12.0 - 9.0 * B - 6.0 * C) * x3 + (-18.0 + 12.0 * B + 6.0 * C) * x2 + (6.0 - 2.0 * B)) / 6.0;
    } else if (x < 2.0) {
        return ((-B - 6.0 * C) * x3 + (6.0 * B + 30.0 * C) * x2 + (-12.0 * B - 48.0 * C) * x + (8.0 * B + 24.0 * C)) / 6.0;
    }
    return 0.0;
}

// Support radius in units of the (scaled) kernel.
float support(int k) {
    if (k == K_BOX) return 0.5;
    if (k == K_BILINEAR || k == K_TENT) return 1.0;
    if (k == K_LANCZOS3) return 3.0;
    return 2.0;
}

// Weight of the source texel whose centre is `d` source px from the sample centre.
// `s` = source px per output px, at least 1 (minification widens the kernel).
float weight(int k, float d, float s) {
    if (k == K_BOX) {
        // overlap of the texel [d-0.5, d+0.5] with the footprint [-s/2, s/2]
        float lo = max(d - 0.5, -0.5 * s);
        float hi = min(d + 0.5, 0.5 * s);
        return max(hi - lo, 0.0);
    }
    float x = d / s;
    if (k == K_BILINEAR || k == K_TENT) return max(1.0 - abs(x), 0.0);
    if (k == K_MITCHELL) return mitchell(x);
    float a = (k == K_LANCZOS3) ? 3.0 : 2.0;
    if (abs(x) >= a) return 0.0;
    return sinc(x) * sinc(x / a);
}

vec3 srgb_to_linear(vec3 c) {
    return mix(c / 12.92, pow((c + 0.055) / 1.055, vec3(2.4)), greaterThan(c, vec3(0.04045)));
}
