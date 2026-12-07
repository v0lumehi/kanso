use core::ffi::{c_char, c_int, c_void};

use kanso_gl::gl_api::{GLbitfield, GLboolean, GLenum, GLfloat, GLint, GLsizei, GLsizeiptr, GLuint};

use super::*;

extern "C" {
        // libounce input, window, applet, psm, env
        pub fn padConfigureInput(max_players: u32, style_set: u32);
        pub fn padInitializeWithMask(pad: *mut PadState, mask: u64);
        pub fn padUpdate(pad: *mut PadState);
        pub fn hidInitializeTouchScreen();
        pub fn hidGetTouchScreenStates(states: *mut HidTouchScreenState, total_states: usize) -> usize;
        pub fn psmInitialize() -> ResultCode;
        pub fn psmExit();
        pub fn psmGetBatteryChargePercentage(out: *mut u32) -> ResultCode;
        pub fn psmGetChargerType(out: *mut PsmChargerType) -> ResultCode;

        pub fn nwindowGetDefault() -> *mut NWindow;
        pub fn nwindowSetModeDimensions(
            nw: *mut NWindow,
            handheld_width: u32,
            handheld_height: u32,
            docked_width: u32,
            docked_height: u32,
        ) -> ResultCode;
        pub fn nwindowGetDimensions(nw: *mut NWindow, out_w: *mut u32, out_h: *mut u32) -> ResultCode;

        pub fn appletGetOperationMode() -> AppletOperationMode;
        pub fn appletMainLoop() -> bool;
        pub fn appletRestartProgram(buffer: *const c_void, size: usize) -> ResultCode;
        pub fn appletRequestLaunchApplication(application_id: u64, s: *mut c_void) -> ResultCode;

        pub fn envHasNextLoad() -> bool;
        pub fn envSetNextLoad(path: *const c_char, argv: *const c_char) -> ResultCode;

        // libounce kernel / sync / threading / svc
        pub fn svcGetInfo(out: *mut u64, info_id: u32, handle: Handle, info_sub_id: u64) -> ResultCode;
        pub fn svcSendSyncRequest(session: Handle) -> ResultCode;
        pub fn svcCloseHandle(handle: Handle) -> ResultCode;
        pub fn svcSignalProcessWideKey(key: *mut u32, num: i32);

        pub fn mutexLock(m: *mut Mutex);
        pub fn mutexUnlock(m: *mut Mutex);
        pub fn condvarWaitTimeout(c: *mut CondVar, m: *mut Mutex, timeout: u64) -> ResultCode;

        pub fn threadCreate(
            t: *mut Thread,
            entry: extern "C" fn(*mut c_void),
            arg: *mut c_void,
            stack_mem: *mut c_void,
            stack_sz: usize,
            prio: i32,
            cpuid: i32,
        ) -> ResultCode;
        pub fn threadStart(t: *mut Thread) -> ResultCode;
        pub fn threadWaitForExit(t: *mut Thread) -> ResultCode;
        pub fn threadClose(t: *mut Thread) -> ResultCode;

        // libounce ns / lr / fsldr / fs
        pub fn nsInitialize() -> ResultCode;
        pub fn nsExit();
        pub fn nsListApplicationRecord(
            out_records: *mut NsApplicationRecord,
            count: i32,
            entry_offset: i32,
            out_entrycount: *mut i32,
        ) -> ResultCode;
        pub fn nsListApplicationContentMetaStatus(
            application_id: u64,
            index: i32,
            list: *mut NsApplicationContentMetaStatus,
            list_count: i32,
            out_count: *mut i32,
        ) -> ResultCode;

        pub fn lrInitialize() -> ResultCode;
        pub fn lrExit();
        pub fn lrOpenRegisteredLocationResolver(out: *mut Service) -> ResultCode;
        pub fn lrRegLrResolveProgramPath(reg: *mut Service, tid: u64, out: *mut c_char) -> ResultCode;
        pub fn lrOpenLocationResolver(storage: NcmStorageId, out: *mut Service) -> ResultCode;
        pub fn lrLrResolveProgramPath(lr: *mut Service, tid: u64, out: *mut c_char) -> ResultCode;

        pub fn fsldrInitialize() -> ResultCode;
        pub fn fsldrExit();
        pub fn fsldrOpenCodeFileSystem(
            out_code_info: *mut FsCodeInfo,
            tid: u64,
            storage_id: NcmStorageId,
            path: *const c_char,
            attr: FsContentAttributes,
            out_fs: *mut Service,
        ) -> ResultCode;
        pub fn fsFsOpenFile(fs: *mut Service, path: *const c_char, mode: u32, out: *mut Service) -> ResultCode;
        pub fn fsFileGetSize(file: *mut Service, out: *mut i64) -> ResultCode;
        pub fn fsFileRead(
            file: *mut Service,
            offset: i64,
            buf: *mut c_void,
            size: u64,
            option: u32,
            bytes_read: *mut u64,
        ) -> ResultCode;
        pub fn fsFileClose(file: *mut Service);
        pub fn fsFsClose(fs: *mut Service);

        // newlib / libsysbase POSIX & time
        pub fn __errno() -> *mut c_int;
        pub fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
        pub fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
        pub fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
        pub fn lseek(fd: c_int, offset: i64, whence: c_int) -> i64;
        pub fn close(fd: c_int) -> c_int;
        pub fn fsync(fd: c_int) -> c_int;
        pub fn stat(path: *const c_char, buf: *mut CStat) -> c_int;
        pub fn fstat(fd: c_int, buf: *mut CStat) -> c_int;
        pub fn opendir(name: *const c_char) -> *mut c_void;
        pub fn readdir(dirp: *mut c_void) -> *mut CDirent;
        pub fn closedir(dirp: *mut c_void) -> c_int;
        pub fn mkdir(path: *const c_char, mode: u32) -> c_int;
        pub fn rmdir(path: *const c_char) -> c_int;
        pub fn unlink(path: *const c_char) -> c_int;
        pub fn rename(old: *const c_char, new: *const c_char) -> c_int;
        pub fn time(tloc: *mut i64) -> i64;
        pub fn localtime(timep: *const i64) -> *mut CTm;

        // libzstd
        pub fn ZSTD_decompress(
            dst: *mut c_void,
            dst_capacity: usize,
            src: *const c_void,
            compressed_size: usize,
        ) -> usize;
        pub fn ZSTD_isError(code: usize) -> u32;
        pub fn ZSTD_getErrorName(code: usize) -> *const c_char;
        pub fn ZSTD_createDStream() -> *mut c_void;
        pub fn ZSTD_freeDStream(zds: *mut c_void) -> usize;
        pub fn ZSTD_initDStream(zds: *mut c_void) -> usize;
        pub fn ZSTD_decompressStream(
            zds: *mut c_void,
            output: *mut ZstdOutBuffer,
            input: *mut ZstdInBuffer,
        ) -> usize;

        // EGL
        pub fn eglGetDisplay(display_id: EGLDisplay) -> EGLDisplay;
        pub fn eglInitialize(dpy: EGLDisplay, major: *mut EGLint, minor: *mut EGLint) -> EGLBoolean;
        pub fn eglBindAPI(api: u32) -> EGLBoolean;
        pub fn eglChooseConfig(
            dpy: EGLDisplay,
            attrib_list: *const EGLint,
            configs: *mut EGLConfig,
            config_size: EGLint,
            num_config: *mut EGLint,
        ) -> EGLBoolean;
        pub fn eglCreateWindowSurface(
            dpy: EGLDisplay,
            config: EGLConfig,
            win: EGLNativeWindowType,
            attrib_list: *const EGLint,
        ) -> EGLSurface;
        pub fn eglQuerySurface(
            dpy: EGLDisplay,
            surface: EGLSurface,
            attribute: EGLint,
            value: *mut EGLint,
        ) -> EGLBoolean;
        pub fn eglCreateContext(
            dpy: EGLDisplay,
            config: EGLConfig,
            share_context: EGLContext,
            attrib_list: *const EGLint,
        ) -> EGLContext;
        pub fn eglMakeCurrent(
            dpy: EGLDisplay,
            draw: EGLSurface,
            read: EGLSurface,
            ctx: EGLContext,
        ) -> EGLBoolean;
        pub fn eglSwapInterval(dpy: EGLDisplay, interval: EGLint) -> EGLBoolean;
        pub fn eglSwapBuffers(dpy: EGLDisplay, surface: EGLSurface) -> EGLBoolean;
        pub fn eglDestroyContext(dpy: EGLDisplay, ctx: EGLContext) -> EGLBoolean;
        pub fn eglDestroySurface(dpy: EGLDisplay, surface: EGLSurface) -> EGLBoolean;
        pub fn eglTerminate(dpy: EGLDisplay) -> EGLBoolean;

        // GLESv2
        pub fn glFinish();
        pub fn glViewport(x: GLint, y: GLint, width: GLsizei, height: GLsizei);
        pub fn glScissor(x: GLint, y: GLint, width: GLsizei, height: GLsizei);
        pub fn glEnable(cap: GLenum);
        pub fn glDisable(cap: GLenum);
        pub fn glBlendFunc(sfactor: GLenum, dfactor: GLenum);
        pub fn glClearColor(red: GLfloat, green: GLfloat, blue: GLfloat, alpha: GLfloat);
        pub fn glClear(mask: GLbitfield);
        pub fn glPixelStorei(pname: GLenum, param: GLint);
        pub fn glCreateShader(shader_type: GLenum) -> GLuint;
        pub fn glShaderSource(
            shader: GLuint,
            count: GLsizei,
            string: *const *const c_char,
            length: *const GLint,
        );
        pub fn glCompileShader(shader: GLuint);
        pub fn glGetShaderiv(shader: GLuint, pname: GLenum, params: *mut GLint);
        pub fn glDeleteShader(shader: GLuint);
        pub fn glCreateProgram() -> GLuint;
        pub fn glAttachShader(program: GLuint, shader: GLuint);
        pub fn glBindAttribLocation(program: GLuint, index: GLuint, name: *const c_char);
        pub fn glLinkProgram(program: GLuint);
        pub fn glGetProgramiv(program: GLuint, pname: GLenum, params: *mut GLint);
        pub fn glUseProgram(program: GLuint);
        pub fn glDeleteProgram(program: GLuint);
        pub fn glGetUniformLocation(program: GLuint, name: *const c_char) -> GLint;
        pub fn glUniform1i(location: GLint, v0: GLint);
        pub fn glUniform1f(location: GLint, v0: GLfloat);
        pub fn glUniform2f(location: GLint, v0: GLfloat, v1: GLfloat);
        pub fn glUniform4f(location: GLint, v0: GLfloat, v1: GLfloat, v2: GLfloat, v3: GLfloat);
        pub fn glGenBuffers(n: GLsizei, buffers: *mut GLuint);
        pub fn glBindBuffer(target: GLenum, buffer: GLuint);
        pub fn glBufferData(target: GLenum, size: GLsizeiptr, data: *const c_void, usage: GLenum);
        pub fn glDeleteBuffers(n: GLsizei, buffers: *const GLuint);
        pub fn glEnableVertexAttribArray(index: GLuint);
        pub fn glVertexAttribPointer(
            index: GLuint,
            size: GLint,
            type_: GLenum,
            normalized: GLboolean,
            stride: GLsizei,
            pointer: *const c_void,
        );
        pub fn glDrawArrays(mode: GLenum, first: GLint, count: GLsizei);
        pub fn glGenTextures(n: GLsizei, textures: *mut GLuint);
        pub fn glBindTexture(target: GLenum, texture: GLuint);
        pub fn glTexParameteri(target: GLenum, pname: GLenum, param: GLint);
        pub fn glTexImage2D(
            target: GLenum,
            level: GLint,
            internalformat: GLint,
            width: GLsizei,
            height: GLsizei,
            border: GLint,
            format: GLenum,
            type_: GLenum,
            pixels: *const c_void,
        );
        pub fn glTexSubImage2D(
            target: GLenum,
            level: GLint,
            xoffset: GLint,
            yoffset: GLint,
            width: GLsizei,
            height: GLsizei,
            format: GLenum,
            type_: GLenum,
            pixels: *const c_void,
        );
        pub fn glDeleteTextures(n: GLsizei, textures: *const GLuint);
        pub fn glGenFramebuffers(n: GLsizei, framebuffers: *mut GLuint);
        pub fn glBindFramebuffer(target: GLenum, framebuffer: GLuint);
        pub fn glFramebufferTexture2D(
            target: GLenum,
            attachment: GLenum,
            textarget: GLenum,
            texture: GLuint,
            level: GLint,
        );
        pub fn glDeleteFramebuffers(n: GLsizei, framebuffers: *const GLuint);
        pub fn glGetError() -> GLenum;
        pub fn glGenerateMipmap(target: GLenum);
    }
