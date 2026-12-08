#version 450

// The triangle of the near clip probe (`kanso_vk::clip_probe`): it covers the whole target, and its depth
// goes from -1 at the first corner to +1 at the opposite corner (z = (x + y) / 2, w = 1). The part with a
// depth below 0 is in front of the near plane.
void main() {
    vec2 pos = vec2((gl_VertexIndex << 1) & 2, gl_VertexIndex & 2) * 2.0 - 1.0;
    gl_Position = vec4(pos, (pos.x + pos.y) * 0.5, 1.0);
}
