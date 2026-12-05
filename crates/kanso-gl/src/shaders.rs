//! Dual GLES 2.0 (#version 100) / OpenGL 3.2 Core (#version 150) shaders.

use alloc::format;
use alloc::string::String;

pub fn rect_vs(gles: bool) -> String {
    if gles {
        String::from(
            "#version 100\n\
             attribute vec2 a_pos;\n\
             attribute vec2 a_uv;\n\
             uniform vec2 u_screen;\n\
             varying vec2 v_uv;\n\
             void main() {\n\
               vec2 ndc = vec2(a_pos.x / u_screen.x * 2.0 - 1.0, 1.0 - a_pos.y / u_screen.y * 2.0);\n\
               gl_Position = vec4(ndc, 0.0, 1.0);\n\
               v_uv = a_uv;\n\
             }\n",
        )
    } else {
        String::from(
            "#version 150\n\
             in vec2 a_pos;\n\
             in vec2 a_uv;\n\
             uniform vec2 u_screen;\n\
             out vec2 v_uv;\n\
             void main() {\n\
               vec2 ndc = vec2(a_pos.x / u_screen.x * 2.0 - 1.0, 1.0 - a_pos.y / u_screen.y * 2.0);\n\
               gl_Position = vec4(ndc, 0.0, 1.0);\n\
               v_uv = a_uv;\n\
             }\n",
        )
    }
}

pub fn rect_fs(gles: bool) -> String {
    let header = if gles {
        "#version 100\nprecision highp float;\nvarying vec2 v_uv;\n"
    } else {
        "#version 150\nin vec2 v_uv;\nout vec4 k_frag;\n"
    };
    let out = if gles { "gl_FragColor" } else { "k_frag" };
    format!(
        "{header}\
         uniform vec2 u_size;\n\
         uniform float u_radius;\n\
         uniform float u_border;\n\
         uniform float u_aa;\n\
         uniform vec4 u_fill;\n\
         uniform vec4 u_stroke;\n\
         float sd_round_box(vec2 p, vec2 b, float r) {{\n\
           vec2 q = abs(p) - b + vec2(r);\n\
           return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;\n\
         }}\n\
         void main() {{\n\
           vec2 px = (v_uv - 0.5) * u_size;\n\
           float r = min(u_radius, min(u_size.x, u_size.y) * 0.5);\n\
           float d = sd_round_box(px, u_size * 0.5, r);\n\
           float aa = max(u_aa, 0.25);\n\
           float outer_a = 1.0 - smoothstep(-aa, aa, d);\n\
           vec4 col = u_fill;\n\
           if (u_border > 0.01) {{\n\
             float inner_a = smoothstep(-u_border - aa, -u_border + aa, d);\n\
             col = mix(u_fill, u_stroke, inner_a);\n\
           }}\n\
           {out} = vec4(col.rgb, col.a * outer_a);\n\
         }}\n"
    )
}

pub fn grad_fs(gles: bool) -> String {
    let header = if gles {
        "#version 100\nprecision highp float;\nvarying vec2 v_uv;\n"
    } else {
        "#version 150\nin vec2 v_uv;\nout vec4 k_frag;\n"
    };
    let out = if gles { "gl_FragColor" } else { "k_frag" };
    format!(
        "{header}\
         uniform vec2 u_size;\n\
         uniform float u_radius;\n\
         uniform float u_aa;\n\
         uniform float u_diag;\n\
         uniform vec4 u_top;\n\
         uniform vec4 u_bot;\n\
         float sd_round_box(vec2 p, vec2 b, float r) {{\n\
           vec2 q = abs(p) - b + vec2(r);\n\
           return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;\n\
         }}\n\
         void main() {{\n\
           vec2 px = (v_uv - 0.5) * u_size;\n\
           float r = min(u_radius, min(u_size.x, u_size.y) * 0.5);\n\
           float d = sd_round_box(px, u_size * 0.5, r);\n\
           float aa = max(u_aa, 0.25);\n\
           float a = 1.0 - smoothstep(-aa, aa, d);\n\
           float t = u_diag > 0.5 ? clamp(v_uv.x * 0.55 + v_uv.y * 0.45, 0.0, 1.0) : v_uv.y;\n\
           vec4 col = mix(u_top, u_bot, t);\n\
           {out} = vec4(col.rgb, col.a * a);\n\
         }}\n"
    )
}

pub fn image_vs(gles: bool) -> String {
    if gles {
        String::from(
            "#version 100\n\
             attribute vec2 a_pos;\n\
             attribute vec3 a_uviw;\n\
             uniform vec2 u_screen;\n\
             varying vec2 v_uv;\n\
             void main() {\n\
               vec2 ndc = vec2(a_pos.x / u_screen.x * 2.0 - 1.0, 1.0 - a_pos.y / u_screen.y * 2.0);\n\
               float w = a_uviw.z > 0.01 ? (1.0 / a_uviw.z) : 1.0;\n\
               gl_Position = vec4(ndc * w, 0.0, w);\n\
               v_uv = a_uviw.xy;\n\
             }\n",
        )
    } else {
        String::from(
            "#version 150\n\
             in vec2 a_pos;\n\
             in vec3 a_uviw;\n\
             uniform vec2 u_screen;\n\
             out vec2 v_uv;\n\
             void main() {\n\
               vec2 ndc = vec2(a_pos.x / u_screen.x * 2.0 - 1.0, 1.0 - a_pos.y / u_screen.y * 2.0);\n\
               float w = a_uviw.z > 0.01 ? (1.0 / a_uviw.z) : 1.0;\n\
               gl_Position = vec4(ndc * w, 0.0, w);\n\
               v_uv = a_uviw.xy;\n\
             }\n",
        )
    }
}

pub fn image_fs(gles: bool) -> String {
    let header = if gles {
        "#version 100\nprecision highp float;\nvarying vec2 v_uv;\n"
    } else {
        "#version 150\nin vec2 v_uv;\nout vec4 k_frag;\n"
    };
    let tex_fn = if gles { "texture2D" } else { "texture" };
    let out = if gles { "gl_FragColor" } else { "k_frag" };
    format!(
        "{header}\
         uniform sampler2D u_tex;\n\
         uniform vec2 u_size;\n\
         uniform vec2 u_texel;\n\
         uniform float u_radius;\n\
         uniform float u_aa;\n\
         uniform float u_upscale;\n\
         uniform vec4 u_params;\n\
         float sd_round_box(vec2 p, vec2 b, float r) {{\n\
           vec2 q = abs(p) - b + vec2(r);\n\
           return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;\n\
         }}\n\
         void main() {{\n\
           vec4 c = {tex_fn}(u_tex, v_uv);\n\
           vec3 base_rgb = c.rgb;\n\
           if (u_upscale > 0.001) {{\n\
             vec2 tsize = 1.0 / max(u_texel, vec2(0.00001));\n\
             vec2 sp = v_uv * tsize - 0.5;\n\
             vec2 f = fract(sp);\n\
             vec2 tc = sp - f;\n\
             vec2 f2 = f * f;\n\
             vec2 f3 = f2 * f;\n\
             vec2 w0 = f2 - 0.5 * (f3 + f);\n\
             vec2 w1 = 1.5 * f3 - 2.5 * f2 + 1.0;\n\
             vec2 w3 = 0.5 * (f3 - f2);\n\
             vec2 w2 = 1.0 - w0 - w1 - w3;\n\
             vec2 w12 = w1 + w2;\n\
             vec2 off12 = w2 / max(w12, vec2(0.0001));\n\
             vec2 half_px = u_texel * 0.5;\n\
             vec2 max_uv = vec2(1.0) - half_px;\n\
             vec2 tc0  = clamp((tc - 0.5) * u_texel, half_px, max_uv);\n\
             vec2 tc12 = clamp((tc + 0.5 + off12) * u_texel, half_px, max_uv);\n\
             vec2 tc3  = clamp((tc + 2.5) * u_texel, half_px, max_uv);\n\
             vec3 bc = {tex_fn}(u_tex, vec2(tc12.x, tc12.y)).rgb * (w12.x * w12.y)\n\
                     + {tex_fn}(u_tex, vec2(tc0.x,  tc12.y)).rgb * (w0.x  * w12.y)\n\
                     + {tex_fn}(u_tex, vec2(tc3.x,  tc12.y)).rgb * (w3.x  * w12.y)\n\
                     + {tex_fn}(u_tex, vec2(tc12.x, tc0.y )).rgb * (w12.x * w0.y)\n\
                     + {tex_fn}(u_tex, vec2(tc12.x, tc3.y )).rgb * (w12.x * w3.y);\n\
             float wsum = (w12.x * w12.y) + (w0.x + w3.x) * w12.y + w12.x * (w0.y + w3.y);\n\
             bc = clamp(bc / max(wsum, 0.0001), 0.0, 1.0);\n\
             base_rgb = mix(base_rgb, bc, u_upscale);\n\
           }}\n\
           if (u_params.w > 0.001) {{\n\
             vec3 n = {tex_fn}(u_tex, v_uv + vec2(0.0, -u_texel.y)).rgb;\n\
             vec3 s = {tex_fn}(u_tex, v_uv + vec2(0.0,  u_texel.y)).rgb;\n\
             vec3 w = {tex_fn}(u_tex, v_uv + vec2(-u_texel.x, 0.0)).rgb;\n\
             vec3 e = {tex_fn}(u_tex, v_uv + vec2( u_texel.x, 0.0)).rgb;\n\
             vec3 avg = (n + s + w + e) * 0.25;\n\
             vec3 mn = min(base_rgb, min(min(n, s), min(w, e)));\n\
             vec3 mx = max(base_rgb, max(max(n, s), max(w, e)));\n\
             base_rgb = clamp(base_rgb + (base_rgb - avg) * u_params.w, mn, mx);\n\
           }}\n\
           float lum = dot(base_rgb, vec3(0.2126, 0.7152, 0.0722));\n\
           vec3 rgb = mix(vec3(lum), base_rgb, u_params.y);\n\
           rgb = clamp(rgb * (1.0 + u_params.z), 0.0, 1.0);\n\
           float a = c.a * u_params.x;\n\
           if (u_radius > 0.5) {{\n\
             vec2 px = (v_uv - 0.5) * u_size;\n\
             float r = min(u_radius, min(u_size.x, u_size.y) * 0.5);\n\
             float d = sd_round_box(px, u_size * 0.5, r);\n\
             float aa = max(u_aa, 0.25);\n\
             a *= 1.0 - smoothstep(-aa, aa, d);\n\
           }}\n\
           {out} = vec4(rgb, a);\n\
         }}\n"
    )
}

pub fn blur_fs(gles: bool) -> String {
    let header = if gles {
        "#version 100\nprecision highp float;\nvarying vec2 v_uv;\n"
    } else {
        "#version 150\nin vec2 v_uv;\nout vec4 k_frag;\n"
    };
    let tex_fn = if gles { "texture2D" } else { "texture" };
    let out = if gles { "gl_FragColor" } else { "k_frag" };
    format!(
        "{header}\
         uniform sampler2D u_tex;\n\
         uniform vec2 u_dir;\n\
         void main() {{\n\
           vec4 acc = {tex_fn}(u_tex, v_uv) * 0.16;\n\
           acc += ({tex_fn}(u_tex, v_uv + u_dir * 1.5) + {tex_fn}(u_tex, v_uv - u_dir * 1.5)) * 0.15;\n\
           acc += ({tex_fn}(u_tex, v_uv + u_dir * 3.5) + {tex_fn}(u_tex, v_uv - u_dir * 3.5)) * 0.12;\n\
           acc += ({tex_fn}(u_tex, v_uv + u_dir * 5.5) + {tex_fn}(u_tex, v_uv - u_dir * 5.5)) * 0.09;\n\
           acc += ({tex_fn}(u_tex, v_uv + u_dir * 7.5) + {tex_fn}(u_tex, v_uv - u_dir * 7.5)) * 0.06;\n\
           {out} = vec4(acc.rgb, 1.0);\n\
         }}\n"
    )
}

pub fn text_fs(gles: bool) -> String {
    let header = if gles {
        "#version 100\nprecision highp float;\nvarying vec2 v_uv;\n"
    } else {
        "#version 150\nin vec2 v_uv;\nout vec4 k_frag;\n"
    };
    let sample_alpha = if gles {
        "texture2D(u_tex, v_uv).a"
    } else {
        "texture(u_tex, v_uv).r"
    };
    let out = if gles { "gl_FragColor" } else { "k_frag" };
    format!(
        "{header}\
         uniform sampler2D u_tex;\n\
         uniform vec4 u_color;\n\
         void main() {{\n\
           float cov = {sample_alpha};\n\
           {out} = vec4(u_color.rgb, u_color.a * cov);\n\
         }}\n"
    )
}
