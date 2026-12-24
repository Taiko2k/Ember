#version 450
#extension GL_EXT_multiview : require
// Fullscreen triangle; reconstructs a world-space point on the view ray per view.
layout(push_constant) uniform Views {
    mat4 view_proj[2];
    vec4 eye[2];
} pc;
layout(location = 0) out vec4 v_world; // homogeneous, divide per fragment
void main() {
    vec2 p = vec2((gl_VertexIndex << 1) & 2, gl_VertexIndex & 2) * 2.0 - 1.0;
    // z = 0.5 is a finite depth for standard and reverse-Z, finite or infinite far.
    v_world = inverse(pc.view_proj[gl_ViewIndex]) * vec4(p, 0.5, 1.0);
    gl_Position = vec4(p, 0.0, 1.0);
}
