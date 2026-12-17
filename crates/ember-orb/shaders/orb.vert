#version 450
#extension GL_EXT_multiview : require

layout(push_constant) uniform Frame {
    mat4 view_proj[2];
    vec4 eye[2];                // w: NDC pixel width (eye 0) and height (eye 1)
    vec4 center_radius;
    vec4 local_from_world;      // quaternion
    vec4 tint_glow;
    vec4 motion;                // rim, swirl, ripple, swirl phase
    vec4 flow_ripple_phase;     // noise cell offsets, ripple phase
} frame;

layout(location = 0) noperspective out vec4 ray_point;

void main() {
    mat4 vp = frame.view_proj[gl_ViewIndex];
    vec3 center = frame.center_radius.xyz;
    float radius = frame.center_radius.w;
    vec4 projected_center = vp * vec4(center, 1.0);
    vec4 dx = vp[0] * radius;
    vec4 dy = vp[1] * radius;
    vec4 dz = vp[2] * radius;
    float w_span = abs(dx.w) + abs(dy.w) + abs(dz.w);
    if (projected_center.w + w_span <= 0.0) {
        gl_Position = vec4(2.0, 2.0, 0.5, 1.0);
        ray_point = vec4(0.0);
        return;
    }

    vec2 low = vec2(-1.0);
    vec2 high = vec2(1.0);
    // Project a bounding box conservatively. Only fall back to the viewport where
    // the box crosses the eye plane, so no perspective division occurs behind the eye.
    if (projected_center.w - w_span > 0.0) {
        low = vec2(1.0);
        high = vec2(-1.0);
        for (int corner = 0; corner < 8; ++corner) {
            vec4 p = projected_center
                + ((corner & 1) == 0 ? -dx : dx)
                + ((corner & 2) == 0 ? -dy : dy)
                + ((corner & 4) == 0 ? -dz : dz);
            vec2 ndc = p.xy / p.w;
            low = min(low, ndc);
            high = max(high, ndc);
        }
        vec2 pad = 2.0 * vec2(frame.eye[0].w, frame.eye[1].w);
        low = clamp(low - pad, -1.0, 1.0);
        high = clamp(high + pad, -1.0, 1.0);
    }

    vec2 ndc = mix(low, high, vec2(gl_VertexIndex & 1, gl_VertexIndex >> 1));
    // A finite point along the ray even with an infinite far plane or reverse Z.
    ray_point = inverse(vp) * vec4(ndc, 0.5, 1.0);
    gl_Position = vec4(ndc, 0.5, 1.0);
}
