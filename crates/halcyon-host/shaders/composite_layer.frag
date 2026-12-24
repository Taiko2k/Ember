#version 460
// Debug composite (CaptureEyes): one eye of a projection layer (2-layer array), full screen.
layout(set = 0, binding = 0) uniform sampler2DArray tex;
layout(push_constant, std430) uniform Push {
    mat4 unused;
    vec4 uv;      // x, y unused; z: array layer; w: 1 = opaque layer (ignore alpha)
} pc;
layout(location = 0) out vec4 o;
void main() {
    vec2 size = vec2(textureSize(tex, 0).xy);
    vec4 c = texelFetch(tex, ivec3(ivec2(gl_FragCoord.xy), int(pc.uv.z)), 0);
    o = pc.uv.w > 0.5 ? vec4(c.rgb, 1.0) : c;
}
