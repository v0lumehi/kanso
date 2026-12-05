//! Minimal C-ABI OpenGL ES 2.0 / OpenGL 3.2 Core function table (no_std).

use core::ffi::{c_char, c_int, c_uint, c_void};

pub type GLenum = c_uint;
pub type GLboolean = u8;
pub type GLbitfield = c_uint;
pub type GLint = c_int;
pub type GLuint = c_uint;
pub type GLsizei = c_int;
pub type GLfloat = f32;
pub type GLsizeiptr = isize;

pub const GL_COLOR_BUFFER_BIT: GLbitfield = 0x0000_4000;
pub const GL_TRIANGLES: GLenum = 0x0004;
pub const GL_TRIANGLE_STRIP: GLenum = 0x0005;
pub const GL_SRC_ALPHA: GLenum = 0x0302;
pub const GL_ONE_MINUS_SRC_ALPHA: GLenum = 0x0303;
pub const GL_BLEND: GLenum = 0x0BE2;
pub const GL_SCISSOR_TEST: GLenum = 0x0C11;
pub const GL_UNPACK_ALIGNMENT: GLenum = 0x0CF5;
pub const GL_TEXTURE_2D: GLenum = 0x0DE1;
pub const GL_UNSIGNED_BYTE: GLenum = 0x1401;
pub const GL_FLOAT: GLenum = 0x1406;
pub const GL_RED: GLenum = 0x1903;
pub const GL_ALPHA: GLenum = 0x1906;
pub const GL_RGBA: GLenum = 0x1908;
pub const GL_NEAREST: GLint = 0x2600;
pub const GL_LINEAR: GLint = 0x2601;
pub const GL_LINEAR_MIPMAP_LINEAR: GLint = 0x2703;
pub const GL_TEXTURE_MAG_FILTER: GLenum = 0x2800;
pub const GL_TEXTURE_MIN_FILTER: GLenum = 0x2801;
pub const GL_TEXTURE_WRAP_S: GLenum = 0x2802;
pub const GL_TEXTURE_WRAP_T: GLenum = 0x2803;
pub const GL_CLAMP_TO_EDGE: GLint = 0x812F;
pub const GL_ARRAY_BUFFER: GLenum = 0x8892;
pub const GL_DYNAMIC_DRAW: GLenum = 0x88E8;
pub const GL_FRAGMENT_SHADER: GLenum = 0x8B30;
pub const GL_VERTEX_SHADER: GLenum = 0x8B31;
pub const GL_COMPILE_STATUS: GLenum = 0x8B81;
pub const GL_LINK_STATUS: GLenum = 0x8B82;
pub const GL_FRAMEBUFFER: GLenum = 0x8D40;
pub const GL_COLOR_ATTACHMENT0: GLenum = 0x8CE0;

#[repr(C)]
#[derive(Copy, Clone)]
pub struct GlApi {
    pub is_gles: bool,
    pub viewport: unsafe extern "C" fn(GLint, GLint, GLsizei, GLsizei),
    pub scissor: unsafe extern "C" fn(GLint, GLint, GLsizei, GLsizei),
    pub enable: unsafe extern "C" fn(GLenum),
    pub disable: unsafe extern "C" fn(GLenum),
    pub blend_func: unsafe extern "C" fn(GLenum, GLenum),
    pub clear_color: unsafe extern "C" fn(GLfloat, GLfloat, GLfloat, GLfloat),
    pub clear: unsafe extern "C" fn(GLbitfield),
    pub pixel_storei: unsafe extern "C" fn(GLenum, GLint),

    pub create_shader: unsafe extern "C" fn(GLenum) -> GLuint,
    pub shader_source: unsafe extern "C" fn(GLuint, GLsizei, *const *const c_char, *const GLint),
    pub compile_shader: unsafe extern "C" fn(GLuint),
    pub get_shaderiv: unsafe extern "C" fn(GLuint, GLenum, *mut GLint),
    pub delete_shader: unsafe extern "C" fn(GLuint),

    pub create_program: unsafe extern "C" fn() -> GLuint,
    pub attach_shader: unsafe extern "C" fn(GLuint, GLuint),
    pub bind_attrib_location: unsafe extern "C" fn(GLuint, GLuint, *const c_char),
    pub link_program: unsafe extern "C" fn(GLuint),
    pub get_programiv: unsafe extern "C" fn(GLuint, GLenum, *mut GLint),
    pub use_program: unsafe extern "C" fn(GLuint),
    pub delete_program: unsafe extern "C" fn(GLuint),
    pub get_uniform_location: unsafe extern "C" fn(GLuint, *const c_char) -> GLint,

    pub uniform1i: unsafe extern "C" fn(GLint, GLint),
    pub uniform1f: unsafe extern "C" fn(GLint, GLfloat),
    pub uniform2f: unsafe extern "C" fn(GLint, GLfloat, GLfloat),
    pub uniform4f: unsafe extern "C" fn(GLint, GLfloat, GLfloat, GLfloat, GLfloat),

    pub gen_buffers: unsafe extern "C" fn(GLsizei, *mut GLuint),
    pub bind_buffer: unsafe extern "C" fn(GLenum, GLuint),
    pub buffer_data: unsafe extern "C" fn(GLenum, GLsizeiptr, *const c_void, GLenum),
    pub delete_buffers: unsafe extern "C" fn(GLsizei, *const GLuint),

    pub enable_vertex_attrib_array: unsafe extern "C" fn(GLuint),
    pub vertex_attrib_pointer:
        unsafe extern "C" fn(GLuint, GLint, GLenum, GLboolean, GLsizei, *const c_void),
    pub draw_arrays: unsafe extern "C" fn(GLenum, GLint, GLsizei),

    pub gen_textures: unsafe extern "C" fn(GLsizei, *mut GLuint),
    pub bind_texture: unsafe extern "C" fn(GLenum, GLuint),
    pub tex_parameteri: unsafe extern "C" fn(GLenum, GLenum, GLint),
    pub tex_image_2d: unsafe extern "C" fn(
        GLenum,
        GLint,
        GLint,
        GLsizei,
        GLsizei,
        GLint,
        GLenum,
        GLenum,
        *const c_void,
    ),
    pub tex_sub_image_2d: unsafe extern "C" fn(
        GLenum,
        GLint,
        GLint,
        GLint,
        GLsizei,
        GLsizei,
        GLenum,
        GLenum,
        *const c_void,
    ),
    pub delete_textures: unsafe extern "C" fn(GLsizei, *const GLuint),

    pub gen_framebuffers: unsafe extern "C" fn(GLsizei, *mut GLuint),
    pub bind_framebuffer: unsafe extern "C" fn(GLenum, GLuint),
    pub framebuffer_texture_2d: unsafe extern "C" fn(GLenum, GLenum, GLenum, GLuint, GLint),
    pub delete_framebuffers: unsafe extern "C" fn(GLsizei, *const GLuint),

    /// Optional on GLES2, required on GL 3.2 Core.
    pub gen_vertex_arrays: Option<unsafe extern "C" fn(GLsizei, *mut GLuint)>,
    pub bind_vertex_array: Option<unsafe extern "C" fn(GLuint)>,
    pub get_error: unsafe extern "C" fn() -> GLenum,
    pub generate_mipmap: Option<unsafe extern "C" fn(GLenum)>,
}
