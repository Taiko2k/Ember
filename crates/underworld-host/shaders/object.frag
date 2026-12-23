#version 460
#include "common.glsl"
layout(set = 1, binding = 0) uniform sampler2D tex;
layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 o;   // premultiplied "over" blending
void main() {
    o = texture(tex, v_uv);
    // One that writes depth: nothing where its corners are cut off.
    if (pc.color.z > 0.0 && o.a < 0.5) discard;
}
