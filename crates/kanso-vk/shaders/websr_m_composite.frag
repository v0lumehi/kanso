#version 450

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 o_col;
layout(set = 0, binding = 0) uniform sampler2D u_hi;

float luma3(vec3 c) {
    return c.g * 0.5 + (c.r * 0.25 + c.b * 0.25);
}

// Fast 5-tap bilinear-trick Catmull-Rom bicubic sample (exact at 1:1 texel centers).
vec3 sample_catmull_rom(vec2 uv, vec2 tex_sz, vec2 inv_sz) {
    vec2 pos = uv * tex_sz;
    vec2 center = floor(pos - 0.5) + 0.5;
    vec2 f = pos - center;
    vec2 f2 = f * f;
    vec2 f3 = f2 * f;

    vec2 w0 = f2 - 0.5 * (f3 + f);
    vec2 w1 = 1.5 * f3 - 2.5 * f2 + 1.0;
    vec2 w3 = 0.5 * (f3 - f2);
    vec2 w2 = 1.0 - w0 - w1 - w3;

    vec2 w12 = w1 + w2;
    vec2 tc0 = (center - 1.0) * inv_sz;
    vec2 tc12 = (center + w2 / w12) * inv_sz;
    vec2 tc3 = (center + 2.0) * inv_sz;

    vec3 c0 = texture(u_hi, vec2(tc12.x, tc0.y)).rgb;
    vec3 c1 = texture(u_hi, vec2(tc0.x, tc12.y)).rgb;
    vec3 c2 = texture(u_hi, vec2(tc12.x, tc12.y)).rgb;
    vec3 c3 = texture(u_hi, vec2(tc3.x, tc12.y)).rgb;
    vec3 c4 = texture(u_hi, vec2(tc12.x, tc3.y)).rgb;

    float s0 = w12.x * w0.y;
    float s1 = w0.x * w12.y;
    float s2 = w12.x * w12.y;
    float s3 = w3.x * w12.y;
    float s4 = w12.x * w3.y;
    return clamp((c0 * s0 + c1 * s1 + c2 * s2 + c3 * s3 + c4 * s4) / (s0 + s1 + s2 + s3 + s4), 0.0, 1.0);
}

void main() {
    vec2 tex_sz = vec2(textureSize(u_hi, 0));
    vec2 inv_sz = 1.0 / tex_sz;
    vec3 e = sample_catmull_rom(v_uv, tex_sz, inv_sz);

    // Subtle contrast-adaptive RCAS at output-pixel / source-texel spacing (halo-free).
    vec2 step_uv = max(vec2(abs(dFdx(v_uv.x)), abs(dFdy(v_uv.y))), inv_sz);
    vec3 b = texture(u_hi, v_uv + vec2(0.0, -step_uv.y)).rgb;
    vec3 d = texture(u_hi, v_uv + vec2(-step_uv.x, 0.0)).rgb;
    vec3 f = texture(u_hi, v_uv + vec2(step_uv.x, 0.0)).rgb;
    vec3 h = texture(u_hi, v_uv + vec2(0.0, step_uv.y)).rgb;

    float bL = luma3(b), dL = luma3(d), eL = luma3(e), fL = luma3(f), hL = luma3(h);
    float nz = 0.25 * (bL + dL + fL + hL) - eL;
    float rmax = max(max(max(bL, dL), max(fL, hL)), eL);
    float rmin = min(min(min(bL, dL), min(fL, hL)), eL);
    nz = 1.0 - 0.5 * clamp(abs(nz) / max(rmax - rmin, 1e-3), 0.0, 1.0);

    vec3 mn = min(min(b, d), min(f, h));
    vec3 mxC = max(max(b, d), max(f, h));
    vec3 hitMin = min(mn, e) / max(4.0 * mxC, vec3(1e-3));
    vec3 hitMax = (1.0 - max(mxC, e)) / min(4.0 * mn - 4.0, vec3(-1e-3));
    vec3 lobeRGB = max(-hitMin, hitMax);
    float lobe = max(-0.1875, min(max(lobeRGB.r, max(lobeRGB.g, lobeRGB.b)), 0.0)) * 0.65 * nz;

    vec3 col = ((b + d + f + h) * lobe + e) / (4.0 * lobe + 1.0);
    o_col = vec4(clamp(col, 0.0, 1.0), 1.0);
}
