#version 450
#extension GL_EXT_multiview : require
// Floor grid lines, computed per pixel so they are as sharp as the display at any distance.
layout(push_constant) uniform Views {
    mat4 view_proj[2];
    vec4 eye[2];
} pc;
layout(set = 0, binding = 2, std140) uniform DrawParams {
    vec4 grid_color;
    vec4 grid_fade;    // start, end, power, half size
    vec4 grid_misc;    // floor y, cell size, line width near the viewer, eye height (m)
    vec4 dither;
} dp;
layout(location = 0) in vec3 v_pos;
layout(location = 0) out vec4 o_color;

// Length of [0, x] covered by lines of width w centred on multiples of cell.
vec2 covered(vec2 x, float cell, float w) {
    x += 0.5 * w;
    vec2 i = floor(x / cell);
    return i * w + min(x - i * cell, vec2(w));
}

void main() {
    vec2 p = v_pos.xz;
    float cell = dp.grid_misc.y, eye_h = dp.grid_misc.w;
    float dist = length(p - pc.eye[gl_ViewIndex].xz);
    // Widen with distance to keep roughly the same angular width.
    float w = min(dp.grid_misc.z * sqrt(dist * dist + eye_h * eye_h) / eye_h, cell);
    // Exact average over the pixel footprint: thin lines dim instead of breaking up, and the
    // slightly wide footprint keeps edges from crawling as the head moves.
    vec2 foot = max(1.2 * vec2(length(vec2(dFdx(p.x), dFdy(p.x))), length(vec2(dFdx(p.y), dFdy(p.y)))), 1e-5);
    vec2 c = clamp((covered(p + 0.5 * foot, cell, w) - covered(p - 0.5 * foot, cell, w)) / foot, 0.0, 1.0);
    float cov = 1.0 - (1.0 - c.x) * (1.0 - c.y);

    float t = clamp((dist - dp.grid_fade.x) / max(dp.grid_fade.y - dp.grid_fade.x, 1e-3), 0.0, 1.0);
    float a = cov * dp.grid_color.a * pow(1.0 - t, dp.grid_fade.z);
    if (a < 1.0 / 1024.0) discard; // only line pixels write depth
    o_color = vec4(dp.grid_color.rgb * a, a); // premultiplied
}
