#version 450

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 o_col;

layout(set = 0, binding = 0) uniform sampler2D u_hi;

void main() {
    o_col = vec4(texture(u_hi, v_uv).rgb, 1.0);
}
