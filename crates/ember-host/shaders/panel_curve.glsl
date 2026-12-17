// Debug capture and laser depth use the same cylinder as the OpenXR layer.
const int PANEL_SEGMENTS = 48;

vec2 panel_uv_coord(vec2 corner, int index, float half_angle) {
    if (half_angle == 0.0) return corner;
    return vec2((corner.x + 1.0 + 2.0 * float(index / 6)) / float(PANEL_SEGMENTS) - 1.0, corner.y);
}

// The model matrix scales both x and z by the panel's half-width.
vec3 panel_vertex(vec2 q, float half_angle) {
    if (half_angle == 0.0) return vec3(q, 0.0);
    float angle = q.x * half_angle;
    float sag = sin(0.5 * angle);
    return vec3(sin(angle) / half_angle, q.y, 2.0 * sag * sag / half_angle);
}
