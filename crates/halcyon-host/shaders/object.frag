#version 460
#include "common.glsl"
layout(set = 1, binding = 0) uniform sampler2D tex;
layout(location = 0) in vec2 v_uv;
layout(location = 1) flat in vec3 v_end; // the used part, and the opacity
layout(location = 0) out vec4 o;   // premultiplied "over" blending
void main() {
    // A film reaches to the very edge of its image: that is made soft here.
    vec2 edge = clamp(min(v_uv, v_end.xy - v_uv) / max(fwidth(v_uv), vec2(1e-6)) + 0.5, 0.0, 1.0);
    o = texture(tex, v_uv) * v_end.z * edge.x * edge.y;
    // One that writes depth (colour.w): nothing where its corners are cut off.
    if (pc.color.w > 0.0 && o.a < 0.5) discard;
}
