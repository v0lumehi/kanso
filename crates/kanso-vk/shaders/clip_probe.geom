#version 450

// The geometry shader of the near clip probe: it gives each triangle to layer 0 as it is, the way a game
// draws the faces of a cube map in one pass.
layout(triangles) in;
layout(triangle_strip, max_vertices = 3) out;

void main() {
    for (int i = 0; i < 3; i++) {
        gl_Position = gl_in[i].gl_Position;
        gl_Layer = 0;
        EmitVertex();
    }
    EndPrimitive();
}
