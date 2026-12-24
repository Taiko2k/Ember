#version 450
// Display-list primitives: SDF rounded rects (analytic AA), gradients, borders, blurred
// shadows/glows, atlas glyphs and icons, and the smoked-glass material. All maths in linear
// light; output is premultiplied alpha, blended ONE / ONE_MINUS_SRC_ALPHA into an sRGB target.
layout(location = 0) in vec2 vPos;
layout(location = 1) flat in uint vInst;
layout(location = 0) out vec4 outColor;
layout(std430, set = 0, binding = 0) readonly buffer Inst { vec4 d[]; } inst;
layout(set = 0, binding = 1) uniform sampler2D atlas;
layout(set = 0, binding = 2) uniform sampler2D env;
layout(set = 1, binding = 0) uniform sampler2D picture;
layout(push_constant) uniform PC { vec2 target; float text_gamma; float opacity; vec4 r0; vec4 r1; vec4 r2; vec4 panel; } pc;
const uint S = 16u;
const uint CLIPS = 16384u * S;
const float PI = 3.14159265;

vec2 roundedBoxOffset(vec2 p, vec4 box, vec4 r, out float rad) {
    vec2 hs = box.zw * 0.5;
    p -= box.xy + hs;
    rad = p.x < 0.0 ? (p.y < 0.0 ? r.x : r.w) : (p.y < 0.0 ? r.y : r.z);
    rad = clamp(rad, 0.0, max(0.0, min(hs.x, hs.y)));
    return abs(p) - hs + rad;
}

float sdRRect(vec2 p, vec4 box, vec4 r) {
    float rad;
    vec2 q = roundedBoxOffset(p, box, r, rad);
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - rad;
}

// The SDF is in output pixels. Its normal spans one pixel along an axis and
// up to sqrt(2) pixels across a diagonal of the square pixel.
float aaRRect(vec2 p, vec4 box, vec4 r, out float d) {
    float rad;
    vec2 q = roundedBoxOffset(p, box, r, rad);
    vec2 corner = max(q, 0.0);
    float len = length(corner);
    d = min(max(q.x, q.y), 0.0) + len - rad;
    return max(1.0, (corner.x + corner.y) / max(len, 1e-6));
}

float cov(float d, float width) { return clamp(0.5 - d / width, 0.0, 1.0); }

float srgbEnc(float x) { return x <= 0.0031308 ? 12.92 * x : 1.055 * pow(x, 1.0 / 2.4) - 0.055; }
float srgbDec(float x) { return x <= 0.04045 ? x / 12.92 : pow((x + 0.055) / 1.055, 2.4); }
float lum(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }

// Make linear-light coverage blending look like the familiar gamma-space text weight.
float textAlpha(float a, vec3 lin) {
    float lt = lum(lin);
    float lb = lt > 0.2 ? 0.02 : 0.85;
    if (abs(lt - lb) < 0.05) return a;
    float e = mix(srgbEnc(lb), srgbEnc(lt), a);
    float a2 = (srgbDec(e) - lb) / (lt - lb);
    return clamp(mix(a, a2, clamp(pc.text_gamma, 0.0, 1.5)), 0.0, 1.0);
}

float ign(vec2 p) { return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715)))); }

vec4 evalFill(uint base, vec2 p) {
    vec4 meta = inst.d[base + 3u];
    uint fk = uint(meta.z + 0.5);
    uint n = uint(meta.y + 0.5);
    if (fk == 0u) return vec4(0.0);
    if (fk == 1u) return inst.d[base + 8u];
    if (n == 0u) return vec4(0.0);
    vec4 g = inst.d[base + 6u];
    float t;
    if (fk == 2u) {
        vec2 a = g.xy, b = g.zw - g.xy;
        t = dot(p - a, b) / max(dot(b, b), 1e-6);
    } else {
        t = length((p - g.xy) / max(g.zw, vec2(1e-6)));
    }
    vec4 pos = inst.d[base + 7u];
    vec4 col = inst.d[base + 8u];
    if (t <= pos.x) return col;
    for (uint i = 1u; i < n; i++) {
        vec4 c1 = inst.d[base + 8u + i];
        float p0 = pos[i - 1u], p1 = pos[i];
        if (t <= p1) return mix(col, c1, clamp((t - p0) / max(p1 - p0, 1e-5), 0.0, 1.0));
        col = c1;
    }
    return col;
}

vec3 envLookup(vec3 dl) {
    vec3 w = vec3(dot(pc.r0.xyz, dl), dot(pc.r1.xyz, dl), dot(pc.r2.xyz, dl));
    w = normalize(w);
    vec2 uv = vec2(atan(w.x, -w.z) / (2.0 * PI) + 0.5, 0.5 - asin(clamp(w.y, -1.0, 1.0)) / PI);
    return textureLod(env, uv, 0.0).rgb;
}

// Glass lit from beneath: a dark body that lets a little of the sky through, light rising from
// the bottom edge (strongest in the middle), a lit line along that edge and a soft rim.
vec4 litGlass(uint b, vec2 uv, float height, float depth, vec2 n, vec3 behind, float gainScale) {
    vec4 g = inst.d[b + 14u];          // near strength, near px, far strength, far px
    vec4 m = inst.d[b + 6u];           // body lift, px scale
    vec3 rim = inst.d[b + 12u].rgb;
    float up = (1.0 - uv.y) * height;
    float across = 1.0 - pow(abs(uv.x * 2.0 - 1.0), 2.5);
    float line = 1.0 - smoothstep(0.6 * m.y, 1.7 * m.y, depth);
    float opacity = inst.d[b + 13u].x;
    vec3 c = inst.d[b + 8u].rgb * opacity * (1.0 + m.x * (1.0 - uv.y));
    c += behind * inst.d[b + 11u].xyz * gainScale / (1.0 + 4.0 * lum(behind));
    c += inst.d[b + 9u].rgb * (g.x * exp(-up / g.y) + g.z * exp(-up / g.w)) * (0.35 + 0.65 * across);
    c += inst.d[b + 10u].rgb * line * smoothstep(0.1, 1.0, -n.y) * (0.25 + 0.65 * across);
    c += rim * line * (0.33 + clamp(n.y, 0.0, 1.0));
    return vec4(c, clamp(opacity, 0.0, 1.0));
}

vec4 glass(uint b, vec2 p, vec4 box, vec4 radii, float d) {
    vec4 tint = inst.d[b + 8u];
    vec4 topc = inst.d[b + 9u];
    vec4 poolc = inst.d[b + 10u];
    vec4 envg = inst.d[b + 11u];       // gain rgb, smoke falloff
    vec4 hi = inst.d[b + 12u];
    vec4 g1 = inst.d[b + 13u];         // opacity, saturation, bevel px, f0
    vec4 g2 = inst.d[b + 14u];         // top rx, ry, fade, pool cx
    vec4 g3 = inst.d[b + 15u];         // reflect gain, smoke, pool cy, highlight width
    float smoke = g3.y;
    float depth = max(-d, 0.0);
    // A circular bevel that reaches the centre forms a continuous glass dome.
    vec2 uv = (p - box.xy) / box.zw;
    float radius = 0.5 * box.z;
    bool dome = box.z == box.w && g1.z >= radius && all(greaterThanEqual(radii, vec4(radius)));
    vec2 out2 = vec2(0.0);
    if (dome) {
        out2 = (uv - 0.5) * 2.0;
    } else if (depth < max(g1.z, g3.w)) {
        vec2 e = vec2(0.75, 0.0);
        vec2 grad = vec2(sdRRect(p + e.xy, box, radii) - sdRRect(p - e.xy, box, radii),
                         sdRRect(p + e.yx, box, radii) - sdRRect(p - e.yx, box, radii));
        if (dot(grad, grad) > 1e-8) out2 = normalize(grad);
    }
    vec2 outward = vec2(out2.x, -out2.y);          // panel space, y up
    float t = g1.z > 0.0 ? clamp(1.0 - depth / g1.z, 0.0, 1.0) : 0.0;
    float tilt = t * t * 0.95;
    vec3 N = dome
        ? normalize(vec3(outward, sqrt(max(1.0 - dot(outward, outward), 0.0))))
        : normalize(vec3(outward * tilt, 1.0));
    vec2 panelPos = (p / pc.panel.zw - 0.5) * pc.panel.xy * vec2(1.0, -1.0);
    vec3 V = normalize(vec3(panelPos, 0.0) - vec3(pc.r0.w, pc.r1.w, pc.r2.w));
    vec3 R = reflect(V, N);
    vec3 Tr = normalize(V - vec3(N.xy * 0.35, 0.0));
    float cosT = clamp(dot(N, -V), 0.0, 1.0);
    float fres = g1.w + (1.0 - g1.w) * pow(1.0 - cosT, 5.0);

    vec3 behind = envLookup(Tr);
    if (!dome && inst.d[b + 6u].z > 0.5)
        return litGlass(b, uv, box.w, depth, outward, behind, 1.0 - envg.w * smoke);
    vec3 refl = envLookup(R);
    vec3 lit = behind * envg.xyz * (1.0 - envg.w * smoke);
    vec3 spec = refl * fres * g3.x;

    // top light: ellipse centred on the top edge, fading out by `fade`
    vec2 tl = (uv - vec2(0.5, 0.0)) / max(g2.xy, vec2(1e-3));
    float topf = 1.0 - smoothstep(0.0, max(g2.z, 0.001), length(tl));
    vec3 top = topc.rgb * topf * (1.0 - 0.35 * smoke);
    // reflected pool below the apps
    vec2 pl = (uv - vec2(g2.w, g3.z)) / max(inst.d[b + 6u].xy, vec2(1e-3));
    vec3 pool = poolc.rgb * (1.0 - smoothstep(0.0, 1.0, length(pl))) * (1.0 - 0.5 * smoke);
    // top-edge highlight: follows the top arc, tapers before the sides
    float topness = clamp(-out2.y, 0.0, 1.0);
    topness = topness * topness;
    float ring = g3.w > 0.0 ? clamp(1.0 - depth / g3.w, 0.0, 1.0) : 0.0;
    vec3 edge = hi.rgb * ring * topness;

    float opacity = g1.x;
    if (dome) {
        // Grazing light traces the rim. A smaller, inset reflection tracks the
        // eye along the upper arc, with a softer return on the opposite edge.
        vec2 light = normalize(vec2(-0.52, 0.85) - 0.35 * V.xy);
        float facing = dot(outward, light) / max(length(outward), 0.001);
        float key = smoothstep(0.35, 1.0, facing);
        float bounce = smoothstep(0.50, 1.0, -facing);
        float rim = 1.0 - smoothstep(0.0, max(g3.w, 1.25), depth);
        float glint = 1.0 - smoothstep(0.0, max(0.085 * radius, 1.0), abs(depth - 0.17 * radius));
        edge = hi.rgb * (rim * (0.22 + 0.68 * key + 0.4 * bounce)
            + glint * smoothstep(0.85, 1.0, facing) * 0.55);
        opacity += 0.15 * smoothstep(0.68, 0.98, length(outward));
    }
    vec3 col = tint.rgb * opacity + lit + spec + top + pool + edge;
    float l = lum(col);
    col = mix(vec3(l), col, g1.y);
    col = col / (1.0 + 0.12 * max(col - 0.7, 0.0));  // soft shoulder
    float a = clamp(opacity + 0.6 * lum(lit + spec + top + pool + edge), 0.0, 1.0);
    return vec4(col, a);
}

void main() {
    uint b = vInst * S;
    vec4 box = inst.d[b + 1u];
    vec4 radii = inst.d[b + 2u];
    vec4 meta = inst.d[b + 3u];
    uint kind = uint(meta.x + 0.5);
    uint clipId = uint(inst.d[b + 4u].x);
    vec4 cl2 = inst.d[b + 5u];
    vec2 p = vPos;
    float clipCoverage = 1.0;
    while (clipId != 0u) {
        uint c = CLIPS + (clipId - 1u) * 3u;
        float clipDist;
        float width = aaRRect(p, inst.d[c], inst.d[c + 1u], clipDist);
        clipCoverage = min(clipCoverage, cov(clipDist, width));
        // Towards the upper and the lower edge of a fading clip.
        vec2 soft = inst.d[c + 2u].yz;
        if (soft.x > 0.0) clipCoverage *= smoothstep(0.0, soft.x, p.y - inst.d[c].y);
        if (soft.y > 0.0) clipCoverage *= smoothstep(0.0, soft.y, inst.d[c].y + inst.d[c].w - p.y);
        if (clipCoverage <= 0.0) { outColor = vec4(0.0); return; }
        clipId = uint(inst.d[c + 2u].x);
    }
    vec4 o = vec4(0.0);
    bool dither = false;
    if (kind == 0u) {
        float d;
        float width = aaRRect(p, box, radii, d);
        float c = cov(d, width);
        vec4 f = evalFill(b, p);
        o = f * c;
        float bw = cl2.y;
        if (bw > 0.0) {
            float inner = min(c, cov(d + bw, width));
            float ring = c - inner;
            vec4 bc = inst.d[b + 12u];
            o = bc * ring + f * (c - bc.a * ring);
        }
        dither = inst.d[b + 3u].z > 1.5;
    } else if (kind == 1u) {
        float d = sdRRect(p, box, radii);
        float sigma = max(meta.w, 0.5);
        // gaussian-blurred edge: 0.5 * erfc(d / (sigma * sqrt2)), tanh-ish approximation
        float x = d / (sigma * 1.4142);
        float a = 0.5 - 0.5 * tanh(1.2 * x + 0.1 * x * x * x);
        o = inst.d[b + 8u] * a;
        dither = true;
    } else if (kind == 2u) {
        vec4 uvr = inst.d[b + 13u];
        vec4 q = inst.d[b];
        vec2 uv = mix(uvr.xy, uvr.zw, (p - q.xy) / (q.zw - q.xy));
        float a = texture(atlas, uv).a;
        vec4 col = inst.d[b + 8u];
        vec3 lin = col.a > 0.0 ? col.rgb / col.a : vec3(0.0);
        o = col * textAlpha(a, lin);
    } else if (kind == 3u) {
        vec4 uvr = inst.d[b + 13u];
        vec4 q = inst.d[b];
        vec2 uv = mix(uvr.xy, uvr.zw, (p - q.xy) / (q.zw - q.xy));
        vec4 s = texture(atlas, uv);
        vec4 tint = inst.d[b + 8u];
        o = meta.y > 1.5 ? s * tint.a : (meta.y > 0.5 ? tint * s.a : s);
    } else if (kind == 6u) {
        vec4 q = inst.d[b];
        o = textureLod(picture, (p - q.xy) / (q.zw - q.xy), meta.y) * inst.d[b + 8u].a;
    } else if (kind == 5u) {
        vec4 ends = inst.d[b + 6u];
        vec2 axis = ends.zw - ends.xy;
        vec2 v = p - ends.xy;
        float t = clamp(dot(v, axis) / max(dot(axis, axis), 1e-6), 0.0, 1.0);
        float d = length(v - t * axis) - inst.d[b + 13u].x;
        o = inst.d[b + 8u] * cov(d, max(fwidth(d), 1.0));
    } else {
        float d;
        float width = aaRRect(p, box, radii, d);
        o = glass(b, p, box, radii, d) * cov(d, width);
        dither = true;
    }
    o *= clipCoverage * pc.opacity;
    if (dither) o.rgb += (ign(gl_FragCoord.xy) - 0.5) * (1.0 / 255.0) * (0.04 + 1.5 * max(o.r, max(o.g, o.b))) * o.a;
    outColor = vec4(clamp(o.rgb, vec3(0.0), vec3(o.a)), o.a);
}
