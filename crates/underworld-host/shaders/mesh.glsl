// How hand tools are lit: all numbers are here. The same formula as in the docs of
// underworld-models, whose colours are chosen for it.
const vec3 LIGHT = vec3(-0.4304, 0.7652, 0.4783);   // towards it, length 1
const float AMBIENT = 0.30;
const float DIFFUSE = 0.70;
const float SKY = 0.15;
const float SHINE = 0.9;
const float SHINE_POWER = 90.0;
const float RIM_POWER = 3.0;
const vec3 RIM_COLOR = vec3(1.0, 0.86, 0.72);
const float RIM_MIX = 0.45;
const float RIM_SOLID = 0.25;     // solid parts have a weak rim
const float RIM_OPACITY = 0.75;   // glass is less clear at its edges

// `rgba` and `e`: the vertex's; `n`: towards the eye; `v`: to the eye. Not premultiplied.
vec4 shade(vec4 rgba, float e, vec3 n, vec3 v) {
    bool glass = rgba.a < 1.0;
    float f = pow(1.0 - clamp(dot(n, v), 0.0, 1.0), RIM_POWER);
    float s = (1.0 - e) * SHINE * pow(max(dot(n, normalize(v + LIGHT)), 0.0), SHINE_POWER);
    float light = AMBIENT + DIFFUSE * max(dot(n, LIGHT), 0.0) + SKY * max(n.y, 0.0);
    vec3 rim = mix(rgba.rgb, RIM_COLOR, RIM_MIX) * f * (glass ? 1.0 : RIM_SOLID) * (1.0 - e);
    float a = glass ? min(rgba.a + (1.0 - rgba.a) * RIM_OPACITY * f + s, 1.0) : 1.0;
    return vec4(rgba.rgb * mix(light, 1.0, e) + rim + s, a);
}
