#version 450

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 o_col;
layout(set = 0, binding = 0) uniform sampler2D u_tex;

layout(push_constant) uniform PC {
    vec4 u_src_rect; // cx, cy, cw, ch
    vec4 u_dims;     // phys_w, phys_h, dst_w, dst_h
} pc;

void main() {
    vec2 p = pc.u_src_rect.xy + v_uv * pc.u_src_rect.zw;
    vec2 sc = max(pc.u_dims.zw / max(pc.u_src_rect.zw, vec2(1.0)), vec2(1.0));
    vec2 fl = floor(p - 0.5) + 0.5;
    vec2 fr = fract(p - 0.5);
    vec2 q = fl + clamp((fr - 0.5) * sc + 0.5, 0.0, 1.0);
    vec2 uv_min = (pc.u_src_rect.xy + 0.5) / pc.u_dims.xy;
    vec2 uv_max = (pc.u_src_rect.xy + pc.u_src_rect.zw - 0.5) / pc.u_dims.xy;
    vec2 uv = clamp(q / pc.u_dims.xy, uv_min, uv_max);
    o_col = vec4(texture(u_tex, uv).rgb, 1.0);
}
