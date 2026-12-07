#version 450
#extension GL_EXT_shader_explicit_arithmetic_types_float16 : require

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 o_col;
layout(set = 0, binding = 0) uniform sampler2D u_tex;

layout(push_constant) uniform PC {
    vec4 u_src_rect; // cx, cy, cw, ch in source pixels
    vec4 u_dims;     // phys_w, phys_h, 1/phys_w, 1/phys_h
} pc;

float16_t luma3(f16vec3 c) {
    return c.g * float16_t(0.5) + (c.r * float16_t(0.25) + c.b * float16_t(0.25));
}

void easu_tap(
    inout f16vec3 aC, inout float16_t aW,
    f16vec2 off, f16vec2 dir, f16vec2 len2,
    float16_t lob, float16_t clp, f16vec3 c) {
    f16vec2 v = f16vec2(dot(off, dir), dot(off, f16vec2(-dir.y, dir.x))) * len2;
    float16_t d2 = min(dot(v, v), clp);
    float16_t wB = float16_t(0.4) * d2 - float16_t(1.0);
    float16_t wA = lob * d2 - float16_t(1.0);
    wB = float16_t(1.5625) * wB * wB - float16_t(0.5625);
    wA *= wA;
    float16_t w = wB * wA;
    aC += c * w;
    aW += w;
}

void main() {
    vec2 crop_min = (pc.u_src_rect.xy + 0.5) * pc.u_dims.zw;
    vec2 crop_max = (pc.u_src_rect.xy + pc.u_src_rect.zw - 0.5) * pc.u_dims.zw;
    vec2 pp = pc.u_src_rect.xy + v_uv * pc.u_src_rect.zw - 0.5;
    vec2 fp = floor(pp);
    f16vec2 off = f16vec2(pp - fp);

    #define S(ox, oy) f16vec3(texture(u_tex, clamp((fp + vec2(ox, oy) + 0.5) * pc.u_dims.zw, crop_min, crop_max)).rgb)
    f16vec3 b = S( 0.0, -1.0);
    f16vec3 c = S( 1.0, -1.0);
    f16vec3 e = S(-1.0,  0.0);
    f16vec3 f = S( 0.0,  0.0);
    f16vec3 g = S( 1.0,  0.0);
    f16vec3 h = S( 2.0,  0.0);
    f16vec3 i = S(-1.0,  1.0);
    f16vec3 j = S( 0.0,  1.0);
    f16vec3 k = S( 1.0,  1.0);
    f16vec3 l = S( 2.0,  1.0);
    f16vec3 n = S( 0.0,  2.0);
    f16vec3 o = S( 1.0,  2.0);
    #undef S

    float16_t lb = luma3(b), lc = luma3(c), le = luma3(e), lf = luma3(f);
    float16_t lg = luma3(g), lh = luma3(h), li = luma3(i), lj = luma3(j);
    float16_t lk = luma3(k), ll = luma3(l), ln = luma3(n), lo = luma3(o);

    float16_t ox1 = float16_t(1.0) - off.x;
    float16_t oy1 = float16_t(1.0) - off.y;
    float16_t w00 = ox1 * oy1;
    float16_t w10 = off.x * oy1;
    float16_t w01 = ox1 * off.y;
    float16_t w11 = off.x * off.y;

    f16vec2 g00 = f16vec2(lg - le, lj - lb);
    f16vec2 g10 = f16vec2(lh - lf, lk - lc);
    f16vec2 g01 = f16vec2(lk - li, ln - lf);
    f16vec2 g11 = f16vec2(ll - lj, lo - lg);

    f16vec2 grad = g00 * w00 + g10 * w10 + g01 * w01 + g11 * w11;
    float16_t g2 = dot(grad, grad);
    f16vec2 dir = (g2 < float16_t(1.0 / 16384.0)) ? f16vec2(1.0, 0.0) : (grad * inversesqrt(g2));

    float16_t lx = max(max(abs(lg - lf), abs(lf - le)), max(abs(lk - lj), abs(lj - li)));
    float16_t ly = max(max(abs(lj - lf), abs(lf - lb)), max(abs(lk - lg), abs(lg - lc)));
    float16_t gx = clamp(abs(grad.x) / max(lx, float16_t(1e-3)), float16_t(0.0), float16_t(1.0));
    float16_t gy = clamp(abs(grad.y) / max(ly, float16_t(1e-3)), float16_t(0.0), float16_t(1.0));
    float16_t len = clamp(float16_t(0.5) * (gx * gx + gy * gy), float16_t(0.0), float16_t(1.0));
    len *= len;

    float16_t stretch = float16_t(1.0) / max(abs(dir.x), abs(dir.y));
    f16vec2 len2 = f16vec2(float16_t(1.0) + (stretch - float16_t(1.0)) * len, float16_t(1.0) - float16_t(0.5) * len);
    float16_t lob = float16_t(0.5) + (float16_t(0.21) - float16_t(0.5)) * len;
    float16_t clp = float16_t(1.0) / lob;

    f16vec3 aC = f16vec3(0.0);
    float16_t aW = float16_t(0.0);
    easu_tap(aC, aW, f16vec2( 0.0, -1.0) - off, dir, len2, lob, clp, b);
    easu_tap(aC, aW, f16vec2( 1.0, -1.0) - off, dir, len2, lob, clp, c);
    easu_tap(aC, aW, f16vec2(-1.0,  0.0) - off, dir, len2, lob, clp, e);
    easu_tap(aC, aW, f16vec2( 0.0,  0.0) - off, dir, len2, lob, clp, f);
    easu_tap(aC, aW, f16vec2( 1.0,  0.0) - off, dir, len2, lob, clp, g);
    easu_tap(aC, aW, f16vec2( 2.0,  0.0) - off, dir, len2, lob, clp, h);
    easu_tap(aC, aW, f16vec2(-1.0,  1.0) - off, dir, len2, lob, clp, i);
    easu_tap(aC, aW, f16vec2( 0.0,  1.0) - off, dir, len2, lob, clp, j);
    easu_tap(aC, aW, f16vec2( 1.0,  1.0) - off, dir, len2, lob, clp, k);
    easu_tap(aC, aW, f16vec2( 2.0,  1.0) - off, dir, len2, lob, clp, l);
    easu_tap(aC, aW, f16vec2( 0.0,  2.0) - off, dir, len2, lob, clp, n);
    easu_tap(aC, aW, f16vec2( 1.0,  2.0) - off, dir, len2, lob, clp, o);

    f16vec3 min4 = min(min(f, g), min(j, k));
    f16vec3 max4 = max(max(f, g), max(j, k));
    f16vec3 res = clamp(aC / max(aW, float16_t(1e-3)), min4, max4);
    o_col = vec4(vec3(res), 1.0);
}
