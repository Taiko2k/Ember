#version 460
layout(set = 1, binding = 0) uniform sampler2D tex;
layout(location = 0) in vec2 v_uv;
layout(location = 1) flat in float v_opacity;
layout(location = 0) out vec4 o;   // premultiplied "over" blending
void main() {
    o = texture(tex, v_uv) * v_opacity;
}
