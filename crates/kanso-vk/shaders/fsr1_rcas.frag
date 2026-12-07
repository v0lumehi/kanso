#version 450
#extension GL_EXT_shader_explicit_arithmetic_types_float16 : require

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 o_col;
layout(set = 0, binding = 0) uniform sampler2D u_tex;

layout(push_constant) uniform PC {
    vec4 u_cfg; // x=sharpness_scale, y=dst_w, z=dst_h, w=0
    vec4 u_pad;
} pc;

float16_t luma3(f16vec3 c) {
    return c.g * float16_t(0.5) + (c.r * float16_t(0.25) + c.b * float16_t(0.25));
}

void main() {
    ivec2 mx = max(ivec2(pc.u_cfg.yz) - 1, ivec2(0));
    ivec2 p = clamp(ivec2(gl_FragCoord.xy), ivec2(0), mx);

    f16vec3 b = f16vec3(texelFetch(u_tex, clamp(p + ivec2( 0, -1), ivec2(0), mx), 0).rgb);
    f16vec3 d = f16vec3(texelFetch(u_tex, clamp(p + ivec2(-1,  0), ivec2(0), mx), 0).rgb);
    f16vec3 e = f16vec3(texelFetch(u_tex, p, 0).rgb);
    f16vec3 f = f16vec3(texelFetch(u_tex, clamp(p + ivec2( 1,  0), ivec2(0), mx), 0).rgb);
    f16vec3 h = f16vec3(texelFetch(u_tex, clamp(p + ivec2( 0,  1), ivec2(0), mx), 0).rgb);

    float16_t bL = luma3(b), dL = luma3(d), eL = luma3(e), fL = luma3(f), hL = luma3(h);

    float16_t nz = float16_t(0.25) * (bL + dL + fL + hL) - eL;
    float16_t rmax = max(max(max(bL, dL), max(fL, hL)), eL);
    float16_t rmin = min(min(min(bL, dL), min(fL, hL)), eL);
    nz = float16_t(1.0) - float16_t(0.5) * clamp(abs(nz) / max(rmax - rmin, float16_t(1e-3)), float16_t(0.0), float16_t(1.0));

    f16vec3 mn = min(min(b, d), min(f, h));
    f16vec3 mxC = max(max(b, d), max(f, h));

    f16vec3 hitMin = min(mn, e) / max(float16_t(4.0) * mxC, f16vec3(1e-3));
    f16vec3 hitMax = (float16_t(1.0) - max(mxC, e)) / min(float16_t(4.0) * mn - float16_t(4.0), f16vec3(-1e-3));
    f16vec3 lobeRGB = max(-hitMin, hitMax);
    float16_t lobe = max(float16_t(-0.1875), min(max(lobeRGB.r, max(lobeRGB.g, lobeRGB.b)), float16_t(0.0))) * float16_t(pc.u_cfg.x) * nz;

    f16vec3 col = ((b + d + f + h) * lobe + e) / (float16_t(4.0) * lobe + float16_t(1.0));
    o_col = vec4(vec3(clamp(col, f16vec3(0.0), f16vec3(1.0))), 1.0);
}
