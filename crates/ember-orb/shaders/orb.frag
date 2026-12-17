#version 450
#extension GL_EXT_multiview : require

layout(push_constant) uniform Frame {
    mat4 view_proj[2];
    vec4 eye[2];
    vec4 center_radius;
    vec4 local_from_world;
    vec4 tint_glow;
    vec4 motion;
    vec4 flow_ripple_phase;
} frame;

layout(set = 0, binding = 0, std140) uniform Glass {
    vec4 shell;             // linear rgb, opacity
    vec4 rim;               // linear rgb, Fresnel power
    vec4 reflection_top;    // linear rgb, strength
    vec4 reflection_bottom; // linear rgb, texture LOD
    vec4 highlight;         // linear rgb, strength
    vec4 cloud_shape;       // radius, noise scale, lower/upper density thresholds
    vec4 cloud_detail;      // octave mix, falloff, spiral contrast, ripple frequency
    vec4 finish;            // rim tint mix, rim bias, band frequency, band contrast
} glass;
#ifdef ORB_RADIANCE
layout(set = 0, binding = 1) uniform sampler2D sky;
#endif

layout(location = 0) noperspective in vec4 ray_point;
layout(location = 0) out vec4 color;

const float PI = 3.14159265358979;

vec3 rotate_local(vec3 p) {
    vec4 q = frame.local_from_world;
    return p + 2.0 * cross(q.xyz, cross(q.xyz, p) + q.w * p);
}

vec2 rotate2(vec2 p, float phase) {
    float s = sin(phase), c = cos(phase);
    return vec2(c * p.x - s * p.y, s * p.x + c * p.y);
}

// Two periodic value-noise octaves. Periodicity keeps the host's wrapped advection
// continuous over arbitrarily long sessions.
vec4 hash4(uvec4 n) {
    n = ((n >> 16u) ^ n) * 0x45d9f3bu;
    n = ((n >> 16u) ^ n) * 0x45d9f3bu;
    return vec4((n >> 16u) ^ n) * (1.0 / 4294967295.0);
}

float volume_noise(vec3 p) {
    uvec3 a = uvec3(ivec3(floor(p))) & 63u;
    uvec3 b = (a + 1u) & 63u;
    uvec4 xy = uvec4(a.x, b.x, a.x, b.x)
        + 97u * uvec4(a.y, a.y, b.y, b.y);
    vec3 f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    vec4 n = mix(hash4(xy + a.z * 6899u), hash4(xy + b.z * 6899u), f.z);
    return mix(mix(n.x, n.y, f.x), mix(n.z, n.w, f.x), f.y);
}

float spiral_density(vec3 p, vec2 arm, float radial, float swirl) {
    vec3 domain = vec3(mix(p.xy, arm, clamp(swirl, 0.0, 1.0)), p.z);
    vec3 cells = domain * glass.cloud_shape.y + frame.flow_ripple_phase.xyz;
    float broad = volume_noise(cells + vec3(7.3, 12.2, -4.1));
    float fine = volume_noise(cells * 2.0 + vec3(-17.1, 1.5, 11.7));
    float cloud = smoothstep(glass.cloud_shape.z, glass.cloud_shape.w,
                             mix(broad, fine, glass.cloud_detail.x));
    float strand = smoothstep(-0.85, 0.72, arm.x / max(radial, 0.09));
    return cloud * mix(1.0, strand, clamp(swirl * glass.cloud_detail.z, 0.0, 1.0));
}

float density(vec3 p, float spiral_mix, float ripple_amount, float inv_cavity2) {
    float radial2 = dot(p.xy, p.xy);
    float radial = sqrt(radial2);
    float swirl = frame.motion.y;
    vec2 arm = rotate2(p.xy, frame.motion.w + swirl * (3.9 * radial - 1.8 * p.z));
    float interior;
    if (spiral_mix >= 1.0) {
        interior = spiral_density(p, arm, radial, swirl);
    } else {
        // A broad ribbon curves through the chord over a continuous bed of light.
        float band = arm.x + 0.72 * arm.y * arm.y + 0.18 * p.z;
        interior = 0.34 * (1.0 + glass.finish.w * sin(glass.finish.z * band));
        if (spiral_mix > 0.0) {
            interior = mix(interior, spiral_density(p, arm, radial, swirl), spiral_mix);
        }
    }
    float depth2 = p.z * p.z;
    if (ripple_amount > 0.0) {
        float radius = sqrt(radial2 + 0.25 * depth2);
        float wave = sin(radius * glass.cloud_detail.w - frame.flow_ripple_phase.w + p.z);
        interior *= max(0.0, 1.0 + ripple_amount * wave * smoothstep(0.03, 0.28, radius));
    }
    float falloff = max(0.0, 1.0 - (radial2 + depth2) * inv_cavity2);
    return interior * pow(falloff, glass.cloud_detail.y);
}

vec3 radiance(vec3 r) {
#ifdef ORB_RADIANCE
    vec2 uv = vec2(0.5 + atan(r.x, -r.z) / (2.0 * PI),
                   0.5 - asin(clamp(r.y, -1.0, 1.0)) / PI);
    return textureLod(sky, uv, glass.reflection_bottom.w).rgb;
#else
    float skyward = smoothstep(-0.38, 0.88, r.y + 0.16 * r.z);
    return mix(glass.reflection_bottom.rgb, glass.reflection_top.rgb, skyward);
#endif
}

void main() {
    vec3 eye = frame.eye[gl_ViewIndex].xyz;
    vec3 dir = normalize(ray_point.xyz - eye * ray_point.w);
    vec3 center = frame.center_radius.xyz;
    float radius = frame.center_radius.w;
    vec3 origin = (eye - center) / radius; // sphere units
    float closest_t = -dot(origin, dir);
    vec3 closest = origin + closest_t * dir;
    float radial2 = dot(closest, closest);

    // Approximate the circular silhouette's local pixel coverage using the
    // derivative of the analytic signed distance. Evaluate before discarding.
    float edge_distance = 1.0 - sqrt(radial2);
    float coverage = clamp(0.5 + edge_distance / max(fwidth(edge_distance), 1e-6), 0.0, 1.0);
    float chord = sqrt(max(0.0, 1.0 - radial2));
    float front_t = closest_t - chord;
    float back_t = closest_t + chord;
    if (coverage <= 0.0 || back_t <= 0.0) {
        discard;
    }

    mat4 vp = frame.view_proj[gl_ViewIndex];
    vec3 surface = closest - chord * dir;
    vec4 clip = vp * vec4(center + radius * surface, 1.0);
    if (front_t <= 0.0 || clip.w <= 0.0 || clip.z < 0.0 || clip.z > clip.w) {
        surface = closest + chord * dir;
        clip = vp * vec4(center + radius * surface, 1.0);
        if (clip.w <= 0.0 || clip.z < 0.0 || clip.z > clip.w) {
            discard;
        }
    }
    gl_FragDepth = clip.z / clip.w;

    // Three stratified points along the visible inner chord. The envelope reaches
    // zero before the shell, leaving a band of glass around the light.
    float glow = 0.0;
    float cavity = glass.cloud_shape.x;
    float cavity2 = cavity * cavity;
    if (radial2 < cavity2 && closest_t > -cavity) {
        float half_path = sqrt(cavity2 - radial2);
        float start = max(-half_path, -closest_t);
        float span = half_path - start;
        if (span > 0.0) {
            vec3 p = rotate_local(closest + start * dir);
            vec3 ray = rotate_local(dir) * span;
            float spiral_mix = smoothstep(0.45, 1.0, frame.motion.y);
            float ripple_amount = mix(min(frame.motion.z, 0.35), frame.motion.z, spiral_mix);
            float inv_cavity2 = 1.0 / cavity2;
            glow = span * (0.28 * density(p + ray * 0.19, spiral_mix, ripple_amount, inv_cavity2)
                         + 0.44 * density(p + ray * 0.48, spiral_mix, ripple_amount, inv_cavity2)
                         + 0.28 * density(p + ray * 0.77, spiral_mix, ripple_amount, inv_cavity2));
        }
    }

    vec3 n = normalize(surface);
    vec3 reflected = reflect(dir, n);
    float grazing = 1.0 - abs(dot(n, dir));
    float fresnel = pow(grazing, glass.rim.w);
    // The rim gains light unevenly. A broad upper reflection reads as curved glass.
    float key = smoothstep(-0.85, 0.85, dot(n, vec3(-0.51, 0.80, 0.31)));
    float rim_light = fresnel * (1.0 - glass.finish.y * (1.0 - key));
    vec3 rim_color = mix(glass.rim.rgb, frame.tint_glow.rgb, glass.finish.x);
    float sweep = smoothstep(0.48, 0.99, dot(reflected, vec3(-0.42, 0.74, 0.52)));
    float cross_sweep = dot(reflected, vec3(-0.25, 0.45, -0.86)) / 0.31;
    float softbox = sweep * exp(-cross_sweep * cross_sweep);
    vec3 shell = glass.shell.rgb + radiance(reflected) * glass.reflection_top.w * (0.22 + 0.78 * fresnel)
        + glass.highlight.rgb * glass.highlight.w * softbox
        + rim_color * frame.motion.x * rim_light;
    vec3 light = frame.tint_glow.rgb * frame.tint_glow.w * glow;
    vec3 linear = 1.0 - exp(-(shell + light));
    float opacity = coverage * mix(glass.shell.w, 1.0, fresnel);
    color = vec4(linear * opacity, opacity);
}
