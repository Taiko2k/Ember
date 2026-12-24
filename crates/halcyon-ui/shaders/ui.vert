#version 450
// One instanced quad per primitive. Instances live in a storage buffer (see render/mod.rs).
layout(location = 0) out vec2 vPos;
layout(location = 1) flat out uint vInst;
layout(std430, set = 0, binding = 0) readonly buffer Inst { vec4 d[]; } inst;
layout(push_constant) uniform PC { vec2 target; float text_gamma; float pad; vec4 r0; vec4 r1; vec4 r2; vec4 panel; } pc;
const uint S = 16u;

void main() {
    uint i = uint(gl_InstanceIndex);
    vec4 q = inst.d[i * S];
    vec2 c[6] = vec2[6](vec2(0, 0), vec2(1, 0), vec2(0, 1), vec2(1, 0), vec2(1, 1), vec2(0, 1));
    vec2 u = c[gl_VertexIndex];
    vec2 p = mix(q.xy, q.zw, u);
    vPos = p;
    vInst = i;
    gl_Position = vec4((p + (pc.target - pc.panel.zw) * 0.5) / pc.target * 2.0 - 1.0, 0.0, 1.0);
}
