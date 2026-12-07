//! Switch 2 EGL/GLES2 surface lifecycle and [`GlApi`] dispatch table.

#[cfg(target_os = "none")]
mod imp {
    use core::ptr::{null, null_mut};

    use kanso_gl::gl_api::GlApi;

    use crate::ffi::*;

    pub struct EglState {
        display: EGLDisplay,
        cfg: EGLConfig,
        win: *mut NWindow,
        surface: EGLSurface,
        ctx: EGLContext,
        win_w: u32,
        win_h: u32,
        pub cur_w: u32,
        pub cur_h: u32,
    }

    impl EglState {
        pub fn init() -> Option<Self> {
            unsafe {
                let display = eglGetDisplay(EGL_DEFAULT_DISPLAY);
                if display == EGL_NO_DISPLAY {
                    return None;
                }
                if eglInitialize(display, null_mut(), null_mut()) == EGL_FALSE {
                    return None;
                }
                let _ = eglBindAPI(EGL_OPENGL_ES_API);

                let cfg_attrs = [
                    EGL_RENDERABLE_TYPE,
                    EGL_OPENGL_ES2_BIT,
                    EGL_SURFACE_TYPE,
                    EGL_WINDOW_BIT,
                    EGL_RED_SIZE,
                    8,
                    EGL_GREEN_SIZE,
                    8,
                    EGL_BLUE_SIZE,
                    8,
                    EGL_ALPHA_SIZE,
                    8,
                    EGL_NONE,
                ];
                let mut cfg: EGLConfig = null_mut();
                let mut ncfg: EGLint = 0;
                if eglChooseConfig(display, cfg_attrs.as_ptr(), &mut cfg, 1, &mut ncfg) == EGL_FALSE
                    || ncfg < 1
                {
                    return None;
                }

                let win = nwindowGetDefault();
                let _ = nwindowSetModeDimensions(win, 1920, 1080, 0, 0);
                let mut win_w = 1920u32;
                let mut win_h = 1080u32;
                let _ = nwindowGetDimensions(win, &mut win_w, &mut win_h);
                if appletGetOperationMode() == APPLET_OPERATION_MODE_CONSOLE
                    && (win_w < 1920 || win_h < 1080)
                {
                    let _ = nwindowSetModeDimensions(win, 1920, 1080, 1920, 1080);
                    let _ = nwindowGetDimensions(win, &mut win_w, &mut win_h);
                }

                let surface = eglCreateWindowSurface(display, cfg, win, null());
                if surface == EGL_NO_SURFACE {
                    return None;
                }

                let mut cur_w = win_w;
                let mut cur_h = win_h;
                let mut sw: EGLint = 0;
                let mut sh: EGLint = 0;
                if eglQuerySurface(display, surface, EGL_WIDTH, &mut sw) != EGL_FALSE
                    && eglQuerySurface(display, surface, EGL_HEIGHT, &mut sh) != EGL_FALSE
                    && sw > 0
                    && sh > 0
                {
                    cur_w = sw as u32;
                    cur_h = sh as u32;
                }

                let ctx_attrs = [EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE];
                let ctx = eglCreateContext(display, cfg, EGL_NO_CONTEXT, ctx_attrs.as_ptr());
                if ctx == EGL_NO_CONTEXT {
                    return None;
                }
                if eglMakeCurrent(display, surface, surface, ctx) == EGL_FALSE {
                    return None;
                }
                let _ = eglSwapInterval(display, 1);

                Some(Self {
                    display,
                    cfg,
                    win,
                    surface,
                    ctx,
                    win_w,
                    win_h,
                    cur_w,
                    cur_h,
                })
            }
        }

        pub fn maybe_resize(&mut self) -> bool {
            unsafe {
                let mut nw_w = self.win_w;
                let mut nw_h = self.win_h;
                if r_succeeded(nwindowGetDimensions(self.win, &mut nw_w, &mut nw_h))
                    && nw_w > 0
                    && nw_h > 0
                    && (nw_w != self.win_w || nw_h != self.win_h)
                {
                    if appletGetOperationMode() == APPLET_OPERATION_MODE_CONSOLE
                        && (nw_w < 1920 || nw_h < 1080)
                    {
                        let _ = nwindowSetModeDimensions(self.win, 1920, 1080, 1920, 1080);
                        let _ = nwindowGetDimensions(self.win, &mut nw_w, &mut nw_h);
                    }
                    let _ = eglMakeCurrent(
                        self.display,
                        EGL_NO_SURFACE,
                        EGL_NO_SURFACE,
                        EGL_NO_CONTEXT,
                    );
                    let _ = eglDestroySurface(self.display, self.surface);
                    self.surface = eglCreateWindowSurface(self.display, self.cfg, self.win, null());
                    if self.surface == EGL_NO_SURFACE {
                        return false;
                    }
                    let _ = eglMakeCurrent(self.display, self.surface, self.surface, self.ctx);
                    let _ = eglSwapInterval(self.display, 1);
                    self.win_w = nw_w;
                    self.win_h = nw_h;
                    self.cur_w = nw_w;
                    self.cur_h = nw_h;
                    let mut rsw: EGLint = 0;
                    let mut rsh: EGLint = 0;
                    if eglQuerySurface(self.display, self.surface, EGL_WIDTH, &mut rsw) != EGL_FALSE
                        && eglQuerySurface(self.display, self.surface, EGL_HEIGHT, &mut rsh)
                            != EGL_FALSE
                        && rsw > 0
                        && rsh > 0
                    {
                        self.cur_w = rsw as u32;
                        self.cur_h = rsh as u32;
                    }
                }
                true
            }
        }

        pub fn swap_buffers(&self) {
            unsafe {
                let _ = eglSwapBuffers(self.display, self.surface);
            }
        }

        pub fn shutdown(&mut self) {
            unsafe {
                glFinish();
                let _ = eglMakeCurrent(
                    self.display,
                    EGL_NO_SURFACE,
                    EGL_NO_SURFACE,
                    EGL_NO_CONTEXT,
                );
                if self.ctx != EGL_NO_CONTEXT {
                    let _ = eglDestroyContext(self.display, self.ctx);
                    self.ctx = EGL_NO_CONTEXT;
                }
                if self.surface != EGL_NO_SURFACE {
                    let _ = eglDestroySurface(self.display, self.surface);
                    self.surface = EGL_NO_SURFACE;
                }
                if self.display != EGL_NO_DISPLAY {
                    let _ = eglTerminate(self.display);
                    self.display = EGL_NO_DISPLAY;
                }
            }
        }
    }

    pub fn build_gles_api() -> GlApi {
        GlApi {
            is_gles: true,
            viewport: glViewport,
            scissor: glScissor,
            enable: glEnable,
            disable: glDisable,
            blend_func: glBlendFunc,
            clear_color: glClearColor,
            clear: glClear,
            pixel_storei: glPixelStorei,
            create_shader: glCreateShader,
            shader_source: glShaderSource,
            compile_shader: glCompileShader,
            get_shaderiv: glGetShaderiv,
            delete_shader: glDeleteShader,
            create_program: glCreateProgram,
            attach_shader: glAttachShader,
            bind_attrib_location: glBindAttribLocation,
            link_program: glLinkProgram,
            get_programiv: glGetProgramiv,
            use_program: glUseProgram,
            delete_program: glDeleteProgram,
            get_uniform_location: glGetUniformLocation,
            uniform1i: glUniform1i,
            uniform1f: glUniform1f,
            uniform2f: glUniform2f,
            uniform4f: glUniform4f,
            gen_buffers: glGenBuffers,
            bind_buffer: glBindBuffer,
            buffer_data: glBufferData,
            delete_buffers: glDeleteBuffers,
            enable_vertex_attrib_array: glEnableVertexAttribArray,
            vertex_attrib_pointer: glVertexAttribPointer,
            draw_arrays: glDrawArrays,
            gen_textures: glGenTextures,
            bind_texture: glBindTexture,
            tex_parameteri: glTexParameteri,
            tex_image_2d: glTexImage2D,
            tex_sub_image_2d: glTexSubImage2D,
            delete_textures: glDeleteTextures,
            gen_framebuffers: glGenFramebuffers,
            bind_framebuffer: glBindFramebuffer,
            framebuffer_texture_2d: glFramebufferTexture2D,
            delete_framebuffers: glDeleteFramebuffers,
            gen_vertex_arrays: None,
            bind_vertex_array: None,
            get_error: glGetError,
            generate_mipmap: Some(glGenerateMipmap),
        }
    }
}

#[cfg(target_os = "none")]
pub use imp::*;
