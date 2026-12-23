#version 450
// Home sky, baked once into an equirect texture (linear radiance, no tonemapping).
// Direction convention: y up, -z forward. Equirect u = 0.5 + atan(x, -z) / 2pi, v = 0 at zenith.
// Azimuth 0 is forward (-z), positive azimuth turns right (+x).
layout(set = 0, binding = 0, std140) uniform SkyBake {
    vec4 size;          // x: width, y: height, z: seed, w: twilight clouds
    vec4 zenith;        // rgb sky at zenith, w: black point (linear luminance)
    vec4 horizon;       // rgb sky near horizon, w: gradient exponent
    vec4 hband;         // rgb horizon band, w: band height (rad)
    vec4 ground_hz;     // rgb ground just below horizon, w: falloff (rad)
    vec4 ground_nadir;  // rgb ground straight down, w: horizon softness (rad)
    vec4 star_warm;     // rgb warm-white tint, w: star core size (rad, gaussian sigma)
    vec4 star_cool;     // rgb cool-white tint, w: soft max (never saturates past this)
    vec4 star_a;        // x: density scale, y: brightness, z: faint tail factor, w: extra density in band
    vec4 mw_normal;     // xyz galactic-band plane normal, w: band half width (rad)
    vec4 mw_color;      // rgb, w: saturation
    vec4 mw_dust;       // x: dust lane strength, y: lane width (fraction of band), z: lane offset, w: clumpiness
    vec4 glow;          // x: azimuth, y: azimuth width, z: elevation height, w: depth below horizon (rad)
    vec4 glow_color;    // rgb, w: halo strength
    vec4 aur_teal;      // rgb, w: teal decay height (fraction of curtain height)
    vec4 aur_violet;    // rgb, w: ray contrast 0..1
    vec4 aur_geo[2];    // x: azimuth centre, y: half width, z: base elevation, w: height (rad)
    vec4 aur_shape[2];  // x: brightness, y: lower-rim width (rad), z: fold amplitude (rad), w: seed
} P;

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 o_color;

const float PI = 3.14159265358979;

// ---------------------------------------------------------------- hashing / noise
uint pcg(uint v) {
    uint s = v * 747796405u + 2891336453u;
    uint w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (w >> 22u) ^ w;
}
uint hash3(ivec3 c, uint seed) {
    return pcg(uint(c.x) ^ pcg(uint(c.y) ^ pcg(uint(c.z) ^ pcg(seed))));
}
float u01(uint h) { return float(h & 0x00ffffffu) / 16777216.0; }
vec4 rand4(ivec3 c, uint seed) {
    uint h = hash3(c, seed);
    uint h2 = pcg(h), h3 = pcg(h2), h4 = pcg(h3);
    return vec4(u01(h), u01(h2), u01(h3), u01(h4));
}

float vnoise(vec3 p, uint seed) {
    ivec3 i = ivec3(floor(p));
    vec3 f = fract(p);
    vec3 s = f * f * (3.0 - 2.0 * f);
    float n000 = u01(hash3(i + ivec3(0,0,0), seed));
    float n100 = u01(hash3(i + ivec3(1,0,0), seed));
    float n010 = u01(hash3(i + ivec3(0,1,0), seed));
    float n110 = u01(hash3(i + ivec3(1,1,0), seed));
    float n001 = u01(hash3(i + ivec3(0,0,1), seed));
    float n101 = u01(hash3(i + ivec3(1,0,1), seed));
    float n011 = u01(hash3(i + ivec3(0,1,1), seed));
    float n111 = u01(hash3(i + ivec3(1,1,1), seed));
    return mix(mix(mix(n000, n100, s.x), mix(n010, n110, s.x), s.y),
               mix(mix(n001, n101, s.x), mix(n011, n111, s.x), s.y), s.z);
}
float fbm(vec3 p, int oct, uint seed) {
    float a = 0.5, sum = 0.0, norm = 0.0;
    for (int i = 0; i < oct; i++) {
        sum += a * vnoise(p, seed + uint(i) * 101u);
        norm += a;
        p = p * 2.03 + vec3(1.7, -3.1, 2.3);
        a *= 0.5;
    }
    return sum / norm;
}
// 1-D value noise (for aurora rays along azimuth)
float vnoise1(float x, uint seed) {
    float i = floor(x), f = fract(x);
    float a = u01(pcg(uint(int(i)) ^ pcg(seed)));
    float b = u01(pcg(uint(int(i) + 1) ^ pcg(seed)));
    return mix(a, b, f * f * (3.0 - 2.0 * f));
}
float fbm1(float x, int oct, uint seed) {
    float a = 0.5, sum = 0.0, norm = 0.0;
    for (int i = 0; i < oct; i++) {
        sum += a * vnoise1(x, seed + uint(i) * 977u);
        norm += a; x *= 2.13; a *= 0.5;
    }
    return sum / norm;
}

float wrap_pi(float a) { return a - 2.0 * PI * floor((a + PI) / (2.0 * PI)); }

// ---------------------------------------------------------------- galactic band
// Returns band brightness factor (0..~1) and writes a 0..1 "in band" weight for star density.
float galaxy(vec3 d, uint seed, out float in_band) {
    vec3 n = P.mw_normal.xyz;
    float w = P.mw_normal.w;
    float s = dot(d, n);                                    // ~ angular distance from band centre
    float warp = (fbm(d * 2.2, 4, seed + 11u) - 0.5) * w * 0.9;
    float sw = s + warp;
    float width = w * (0.75 + 0.6 * fbm(d * 1.6, 3, seed + 23u));
    float core = exp(-(sw * sw) / (width * width));
    in_band = core;
    // Cloudy structure inside the band.
    float clouds = fbm(d * 7.0, 6, seed + 37u);
    float clump = mix(1.0, smoothstep(0.25, 0.75, clouds) * 1.6, P.mw_dust.w);
    float b = core * clump;
    // Irregular dark dust lane along the band, offset and wobbling.
    float lane_c = P.mw_dust.z * width + (fbm(d * 3.3, 5, seed + 53u) - 0.5) * width * 0.8;
    float lane_w = width * P.mw_dust.y * (0.5 + fbm(d * 5.0, 4, seed + 71u));
    float lane = exp(-pow((sw - lane_c) / lane_w, 2.0));
    float lane_patch = smoothstep(0.3, 0.7, fbm(d * 4.5, 4, seed + 89u));
    b *= 1.0 - P.mw_dust.x * lane * (0.55 + 0.45 * lane_patch);
    // Small dark rifts elsewhere in the band.
    b *= 1.0 - 0.45 * P.mw_dust.x * smoothstep(0.55, 0.8, fbm(d * 11.0, 4, seed + 97u)) * core;
    return b;
}

// ---------------------------------------------------------------- stars
// Jittered stars on a 3-D cell lattice, kept only near the sphere shell of radius N.
vec3 star_layer(vec3 d, float N, float prob, float bright, float gamma, float sigma_px,
                float density_boost, uint seed) {
    vec3 p = d * N;
    ivec3 c0 = ivec3(floor(p));
    vec3 acc = vec3(0.0);
    float sigma = max(P.star_warm.w, sigma_px);
    for (int z = -1; z <= 1; z++)
    for (int y = -1; y <= 1; y++)
    for (int x = -1; x <= 1; x++) {
        ivec3 c = c0 + ivec3(x, y, z);
        vec4 r = rand4(c, seed);
        vec3 sp = vec3(c) + 0.1 + 0.8 * r.xyz;
        float len = length(sp);
        if (abs(len - N) > 0.5) continue;
        vec3 sd = sp / len;
        float pr = prob * density_boost;
        uint h = pcg(hash3(c, seed + 7u));
        if (u01(h) > pr) continue;
        float dist = length(d - sd);
        if (dist > 4.0 * sigma) continue;
        float m = u01(pcg(h));
        float mag = bright * pow(m, gamma);
        float tint = u01(pcg(h + 1u));
        vec3 col = mix(P.star_warm.rgb, P.star_cool.rgb, tint);
        // Brighter stars are a touch larger, still compact and round.
        float sg = sigma * (1.0 + 0.35 * pow(m, gamma * 0.5));
        acc += col * mag * exp(-0.5 * dist * dist / (sg * sg));
    }
    return acc;
}

vec3 stars(vec3 d, float in_band, float texel_ang, uint seed) {
    float dens = P.star_a.x;
    float boost = 1.0 + P.star_a.w * in_band;
    float sigma_px = 0.55 * texel_ang;
    vec3 s = vec3(0.0);
    // Bright sparse stars.
    s += star_layer(d, 22.0 * sqrt(dens), 0.35, P.star_a.y, 5.0, sigma_px, 1.0, seed + 1000u);
    // Medium.
    s += star_layer(d, 45.0 * sqrt(dens), 0.45, P.star_a.y * 0.25, 3.0, sigma_px, mix(1.0, boost, 0.5), seed + 2000u);
    // Dense faint tail, concentrated in the galactic band.
    s += star_layer(d, 95.0 * sqrt(dens), 0.5, P.star_a.y * 0.06 * P.star_a.z, 1.5, sigma_px, boost * 0.6, seed + 3000u);
    // Soft clamp so stars never saturate.
    float mx = P.star_cool.w;
    float l = max(max(s.r, s.g), s.b);
    if (l > 0.0) s *= mx * (1.0 - exp(-l / mx)) / l;
    return s;
}

// ---------------------------------------------------------------- aurora
vec3 curtain(float az, float el, int k) {
    vec4 geo = P.aur_geo[k];
    vec4 sh = P.aur_shape[k];
    uint seed = uint(sh.w);
    float a = wrap_pi(az - geo.x);
    float x = a / geo.y;                                   // -1..1 across the curtain
    if (abs(x) > 1.3) return vec3(0.0);
    // Horizontal envelope, slightly ragged.
    float env = smoothstep(1.05, 0.15, abs(x) + 0.2 * (fbm1(a * 4.0, 3, seed + 5u) - 0.5));
    // Folded lower edge.
    float base = geo.z + sh.z * (sin(x * 1.8 + float(k) * 1.7) * 0.5 + (fbm1(a * 5.0, 3, seed + 9u) - 0.5) * 1.2);
    float t = el - base;                                   // height above the lower rim
    float h = geo.w * (0.6 + 0.8 * fbm1(a * 10.0, 3, seed + 13u));
    // Vertical rays: soft broad striations plus a finer layer, drifting slightly with height.
    float r1 = fbm1(a * 70.0 + t * 8.0, 3, seed + 17u);
    float r2 = fbm1(a * 260.0 + t * 20.0, 2, seed + 19u);
    float rays = mix(1.0, (0.35 + 1.3 * r1) * (0.8 + 0.4 * r2), P.aur_violet.w);
    float lower;
    if (t < 0.0) {
        lower = exp(-(t * t) / (sh.y * sh.y));             // sharp lower rim
    } else {
        lower = 1.0;
    }
    float tt = max(t, 0.0) / h;
    float teal = lower * exp(-tt / P.aur_teal.w) * smoothstep(0.0, 0.08, tt + 0.08);
    float violet = lower * exp(-pow((tt - 0.9) / 0.6, 2.0));
    vec3 col = P.aur_teal.rgb * teal + P.aur_violet.rgb * violet * smoothstep(2.2, 0.8, tt);
    return col * env * rays * sh.x;
}

// Distance along the ray to a curved cloud layer (height in km).
float shell(float y, float height) {
    return 2.0 * height / (y + sqrt(y*y + height / 120.0));
}

// Fade out detail finer than the spacing between samples. Otherwise the same
// small features skip in and out of neighbouring rays as horizontal ripples.
float cloud_noise(vec3 p, int oct, float spacing, uint seed) {
    float sum = 0.0;
    float weight = 0.5;
    for (int i = 0; i < oct && spacing < 0.95; ++i) {
        float band = 1.0 - smoothstep(0.45, 0.95, spacing);
        sum += weight * band * (vnoise(p, seed + uint(i) * 101u) - 0.5);
        // Rotate successive noise layers so their lattice axes do not line up.
        p.xz = mat2(0.8, 0.6, -0.6, 0.8) * p.xz;
        p = p * 2.03 + vec3(1.7, -3.1, 2.3);
        spacing *= 2.03;
        weight *= 0.5;
    }
    return 0.5 + sum;
}

float cloud_density(vec3 p, int oct, float spacing, float softness, uint seed) {
    float h = p.y + dot(p.xz, p.xz) / 480.0;
    float profile = smoothstep(1.0, 1.28, h) * (1.0 - smoothstep(1.4, 1.95, h));
    if (profile == 0.0) return 0.0;
    vec3 q = p * vec3(0.48, 1.1, 0.74);
    q.xz += 0.28 * (vnoise(p * 1.8, seed + 32u) - 0.5);
    float weather = fbm(q * 0.42, 3, seed);
    float billows = cloud_noise(q * 2.2, oct, spacing * 2.2, seed + 11u);
    float density = weather + (0.64 - 0.26 * softness) * (billows - 0.5) - 0.29 * (1.0 - profile);
    if (oct > 3 && density > 0.34 && density < 0.71) {
        // Round off the billow crests and warp the fine structure with the wind.
        vec3 eddy = p * 8.0 + q + vec3(2.1, -1.7, 1.2) * billows;
        float detail = cloud_noise(eddy, 4, spacing * 10.0, seed + 64u) - 0.5;
        density += 0.32 * (1.0 - 0.72 * softness) * (0.126 - sqrt(detail * detail + 0.001));
    }
    return smoothstep(0.466 - 0.031 * softness, 0.579 + 0.031 * softness, density);
}

vec3 cloud_bank(vec3 sky, vec3 d, float e, float sun, float halo, uint seed) {
    // Thin, wind-swept cirrus above the heavier cloud layer.
    vec3 high = d * shell(d.y, 4.0);
    high.z += 1.4 * fbm(high * 0.32, 4, seed + 9u);
    float streaks = fbm(high * vec3(0.36, 0.4, 0.85), 5, seed + 15u);
    float veil = smoothstep(0.28, 0.76, streaks) * (1.0 - smoothstep(0.22, 0.72, e));
    sky = mix(sky, vec3(0.011, 0.005, 0.010) + halo * vec3(0.038, 0.004, 0.008), veil);

    // Integrate front to back. The whole volume is evaluated only at bake time.
    vec3 light = vec3(sin(P.glow.x), -0.075, -cos(P.glow.x));
    float start = shell(d.y, 1.0);
    // Longer paths near the horizon need more samples. Keep their spacing
    // continuous across elevations so adjacent rays don't jump between slices.
    float span = shell(d.y, 1.95) - start;
    float steps = clamp(span * 57.0, 112.0, 256.0);
    float step_len = span / steps;
    // Above the distant bank, soften the repeating folds in both the cloud
    // edges and their shadows. Leave the first ten degrees of sky unchanged.
    float softness = smoothstep(radians(10.0), radians(24.0), e);
    float trans = 1.0;
    vec3 scatter = vec3(0.0);
    for (float i = 0.5; i < steps && trans > 0.01; i += 1.0) {
        vec3 p = d * (start + i * step_len);
        float rho = cloud_density(p, 6, step_len, softness, seed);
        if (rho <= 0.0) continue;
        float extinction = exp(-rho * step_len * 9.0);
        float shadow = 0.16 * cloud_density(p + 0.12 * light, 4, step_len, softness, seed)
                     + 0.38 * cloud_density(p + 0.38 * light, 3, step_len, softness, seed)
                     + 0.82 * cloud_density(p + 0.95 * light, 3, step_len, softness, seed)
                     + 1.7 * cloud_density(p + 2.1 * light, 2, step_len, softness, seed);
        float direct = exp(-5.0 * shadow);
        vec3 ambient = vec3(0.004, 0.003, 0.006) + vec3(0.025, 0.003, 0.006) * halo * exp(-1.4 * shadow);
        vec3 color = ambient + sun * mix(vec3(0.17, 0.006, 0.007), vec3(0.45, 0.045, 0.014), direct) * direct;
        scatter += trans * (1.0 - extinction) * color;
        trans *= extinction;
    }
    return mix(sky, sky * trans + scatter, 1.0 - smoothstep(0.28, 0.72, e));
}

// Overlapping ranges rise on either side of the last light. The more distant
// ridges pick up the colour of the haze in the valley.
vec3 mountains(vec3 sky, float az, float el, float sunset, uint seed) {
    vec3 bearing = vec3(sin(az), 0.0, cos(az));
    float valley = 1.0 - sunset * 0.65;
    for (int i = 0; i < 4; i++) {
        float depth = float(i) / 3.0;
        uint range_seed = seed + 113u * uint(i);
        vec3 p = bearing * (4.5 + 3.0 * depth);
        float peak = 1.0 - abs(2.0 * fbm(p, 6, range_seed) - 1.0);
        float ridge = 0.046 + 0.105 * (peak - 0.6) + 0.096 * (fbm(p * 1.7, 5, range_seed + 1u) - 0.5);
        float height = (ridge * valley + 0.012) * (1.0 - 0.58 * depth) - 0.013 * depth;
        float mist = (1.0 - depth) * (1.0 - depth) * exp(-max(el, 0.0) * 14.0);
        vec3 haze = vec3(0.014, 0.007, 0.015) + sunset * vec3(0.083, 0.012, 0.010);
        vec3 rock = vec3(0.004, 0.0028, 0.005) + mist * haze;
        float edge = mix(0.0028, 0.0013, depth);
        sky = mix(sky, rock, 1.0 - smoothstep(height - edge, height + edge, el));
    }
    return sky;
}

void main() {
    uint seed = uint(P.size.z);
    float az = (v_uv.x - 0.5) * 2.0 * PI;
    float el = (0.5 - v_uv.y) * PI;
    vec3 d = vec3(cos(el) * sin(az), sin(el), -cos(el) * cos(az));
    float texel_ang = PI / P.size.y;                       // vertical texel angle

    float soft = P.ground_nadir.w;
    float sky_w = smoothstep(-soft, soft, el);             // 1 above horizon

    // --- sky dome
    float e = max(el, 0.0);
    float grad = pow(clamp(e / (0.5 * PI), 0.0, 1.0), P.horizon.w);
    vec3 sky = mix(P.horizon.rgb, P.zenith.rgb, grad);
    sky += P.hband.rgb * exp(-e / P.hband.w);

    // --- amber twilight glow
    float da = wrap_pi(az - P.glow.x);
    float gaz = exp(-(da * da) / (P.glow.y * P.glow.y));
    float gaz2 = exp(-(da * da) / (4.0 * P.glow.y * P.glow.y));
    float gel = exp(-e / P.glow.z);
    float gel2 = exp(-e / (3.5 * P.glow.z));
    vec3 glow = P.glow_color.rgb * (gaz * gel + P.glow_color.w * gaz2 * gel2);

    if (P.size.w > 0.5) {
        sky += glow;
        if (e > 0.16) sky += stars(d, 0.0, texel_ang, seed) * smoothstep(0.16, 0.56, e);
        if (sky_w > 0.0 && e < 0.72) {
            sky = cloud_bank(sky, d, e, gaz * gel2, gaz2 * gel2, seed);
            if (e < 0.32) {
                sky += vec3(0.145, 0.009, 0.007) * gaz * exp(-e / 0.065);
                sky = mountains(sky, az, el, gaz, seed);
            }
        }
    } else {
        float in_band;
        float mw = galaxy(d, seed, in_band);
        // Atmospheric extinction near the horizon for everything "out in space".
        float ext = smoothstep(0.0, 0.25, e) * 0.85 + 0.15 * smoothstep(0.0, 0.04, e);
        sky += P.mw_color.rgb * mw * ext;
        sky += stars(d, in_band * mw, texel_ang, seed) * ext;
        sky += glow;
        for (int k = 0; k < 2; k++) sky += curtain(az, el, k);
    }

    // --- ground
    float g = max(-el, 0.0);
    vec3 ground = mix(P.ground_nadir.rgb, P.ground_hz.rgb, exp(-g / P.ground_hz.w));
    ground += P.hband.rgb * 0.6 * exp(-g / (0.25 * P.hband.w));
    ground += P.glow_color.rgb * (P.size.w > 0.5 ? 0.018 : 0.5) * gaz * exp(-g / P.glow.w);

    vec3 c = max(mix(ground, sky, sky_w), 0.0);

    // Pull the near-black haze down to black with a smooth toe that keeps the hue and leaves
    // light well above the black point alone, then restore a little colour.
    float lum = dot(c, vec3(0.2126, 0.7152, 0.0722));
    c *= lum / max(lum + P.zenith.w, 1e-6);
    lum *= lum / max(lum + P.zenith.w, 1e-6);
    c = max(mix(vec3(lum), c, P.mw_color.w), 0.0);

    // Bake-time dither: +-half an ulp of the 11/10-bit float storage.
    vec2 q = v_uv * P.size.xy;
    float n = fract(sin(dot(q, vec2(12.9898, 78.233))) * 43758.5453) - 0.5;
    c *= 1.0 + n / 32.0;
    o_color = vec4(max(c, 0.0), 1.0);
}
