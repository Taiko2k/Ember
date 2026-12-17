#version 450
// Bakes floor-grid line coverage (0..1) into an R8 texture covering the whole quad.
// Line width grows with distance from the quad centre (where the user stands) so that a
// line keeps roughly the same angular width: it never thins below a pixel (shimmer) and
// never gets wider in angle (brightening). Mips + anisotropic filtering handle the rest.
layout(set = 0, binding = 0, std140) uniform GridBake {
    vec4 a;   // x: quad size (m), y: cell size (m), z: line width near (m), w: eye height (m)
    vec4 b;   // x: texture size (texels), y: min line width in texels, z, w: unused
} g;
layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 o;

// Fraction of the texel interval [x0, x1] covered by lines of half-width hw at multiples of cell.
float cover1(float x0, float x1, float cell, float hw) {
    float c = floor((x0 + x1) * 0.5 / cell + 0.5) * cell; // nearest line
    float lo = max(x0, c - hw);
    float hi = min(x1, c + hw);
    return clamp((hi - lo) / (x1 - x0), 0.0, 1.0);
}

void main() {
    float size = g.a.x, cell = g.a.y, w_near = g.a.z, eye_h = g.a.w;
    float texel = size / g.b.x;
    vec2 p = (v_uv - 0.5) * size;           // texel centre in metres, quad centred at origin
    float r = length(p);
    float w = w_near * sqrt(r * r + eye_h * eye_h) / eye_h;
    w = max(w, g.b.y * texel);
    float hw = 0.5 * w;
    float cx = cover1(p.x - 0.5 * texel, p.x + 0.5 * texel, cell, hw);
    float cy = cover1(p.y - 0.5 * texel, p.y + 0.5 * texel, cell, hw);
    float cov = 1.0 - (1.0 - cx) * (1.0 - cy);
    // Keep the line energy of the 2.6 mm line where we had to widen for the texel grid.
    cov *= min(1.0, (w_near * sqrt(r * r + eye_h * eye_h) / eye_h) / w);
    o = vec4(cov, 0.0, 0.0, 1.0);
}
