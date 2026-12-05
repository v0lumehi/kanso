// macOS Cocoa + OpenGL 3.2 Core host (headless FBO snapshots + interactive live preview window).

#import <Cocoa/Cocoa.h>
#import <OpenGL/OpenGL.h>
#import <OpenGL/gl3.h>
#include <stdint.h>
#include <stdbool.h>
#include <stdlib.h>

typedef struct {
    bool is_gles;
    const void* viewport;
    const void* scissor;
    const void* enable;
    const void* disable;
    const void* blend_func;
    const void* clear_color;
    const void* clear;
    const void* pixel_storei;
    const void* create_shader;
    const void* shader_source;
    const void* compile_shader;
    const void* get_shaderiv;
    const void* delete_shader;
    const void* create_program;
    const void* attach_shader;
    const void* bind_attrib_location;
    const void* link_program;
    const void* get_programiv;
    const void* use_program;
    const void* delete_program;
    const void* get_uniform_location;
    const void* uniform1i;
    const void* uniform1f;
    const void* uniform2f;
    const void* uniform4f;
    const void* gen_buffers;
    const void* bind_buffer;
    const void* buffer_data;
    const void* delete_buffers;
    const void* enable_vertex_attrib_array;
    const void* vertex_attrib_pointer;
    const void* draw_arrays;
    const void* gen_textures;
    const void* bind_texture;
    const void* tex_parameteri;
    const void* tex_image_2d;
    const void* tex_sub_image_2d;
    const void* delete_textures;
    const void* gen_framebuffers;
    const void* bind_framebuffer;
    const void* framebuffer_texture_2d;
    const void* delete_framebuffers;
    const void* gen_vertex_arrays;
    const void* bind_vertex_array;
    const void* get_error;
    const void* generate_mipmap;
} KansoGlTable;

void kanso_fill_macos_gl(KansoGlTable* t) {
    t->is_gles = false;
    t->viewport = (const void*)glViewport;
    t->scissor = (const void*)glScissor;
    t->enable = (const void*)glEnable;
    t->disable = (const void*)glDisable;
    t->blend_func = (const void*)glBlendFunc;
    t->clear_color = (const void*)glClearColor;
    t->clear = (const void*)glClear;
    t->pixel_storei = (const void*)glPixelStorei;
    t->create_shader = (const void*)glCreateShader;
    t->shader_source = (const void*)glShaderSource;
    t->compile_shader = (const void*)glCompileShader;
    t->get_shaderiv = (const void*)glGetShaderiv;
    t->delete_shader = (const void*)glDeleteShader;
    t->create_program = (const void*)glCreateProgram;
    t->attach_shader = (const void*)glAttachShader;
    t->bind_attrib_location = (const void*)glBindAttribLocation;
    t->link_program = (const void*)glLinkProgram;
    t->get_programiv = (const void*)glGetProgramiv;
    t->use_program = (const void*)glUseProgram;
    t->delete_program = (const void*)glDeleteProgram;
    t->get_uniform_location = (const void*)glGetUniformLocation;
    t->uniform1i = (const void*)glUniform1i;
    t->uniform1f = (const void*)glUniform1f;
    t->uniform2f = (const void*)glUniform2f;
    t->uniform4f = (const void*)glUniform4f;
    t->gen_buffers = (const void*)glGenBuffers;
    t->bind_buffer = (const void*)glBindBuffer;
    t->buffer_data = (const void*)glBufferData;
    t->delete_buffers = (const void*)glDeleteBuffers;
    t->enable_vertex_attrib_array = (const void*)glEnableVertexAttribArray;
    t->vertex_attrib_pointer = (const void*)glVertexAttribPointer;
    t->draw_arrays = (const void*)glDrawArrays;
    t->gen_textures = (const void*)glGenTextures;
    t->bind_texture = (const void*)glBindTexture;
    t->tex_parameteri = (const void*)glTexParameteri;
    t->tex_image_2d = (const void*)glTexImage2D;
    t->tex_sub_image_2d = (const void*)glTexSubImage2D;
    t->delete_textures = (const void*)glDeleteTextures;
    t->gen_framebuffers = (const void*)glGenFramebuffers;
    t->bind_framebuffer = (const void*)glBindFramebuffer;
    t->framebuffer_texture_2d = (const void*)glFramebufferTexture2D;
    t->delete_framebuffers = (const void*)glDeleteFramebuffers;
    t->gen_vertex_arrays = (const void*)glGenVertexArrays;
    t->bind_vertex_array = (const void*)glBindVertexArray;
    t->get_error = (const void*)glGetError;
    t->generate_mipmap = (const void*)glGenerateMipmap;
}

static CGLContextObj g_cgl = NULL;
static GLuint g_fbo = 0;
static GLuint g_fbo_tex = 0;

bool kanso_macos_headless_init(int width, int height, uint32_t* out_fbo) {
    CGLPixelFormatAttribute attrs[] = {
        kCGLPFAOpenGLProfile, (CGLPixelFormatAttribute)kCGLOGLPVersion_3_2_Core,
        kCGLPFAColorSize, (CGLPixelFormatAttribute)24,
        kCGLPFAAlphaSize, (CGLPixelFormatAttribute)8,
        kCGLPFAAccelerated,
        (CGLPixelFormatAttribute)0
    };
    CGLPixelFormatObj pix = NULL;
    GLint npix = 0;
    if (CGLChoosePixelFormat(attrs, &pix, &npix) != kCGLNoError || !pix) {
        CGLPixelFormatAttribute fallback[] = {
            kCGLPFAOpenGLProfile, (CGLPixelFormatAttribute)kCGLOGLPVersion_3_2_Core,
            kCGLPFARendererID, (CGLPixelFormatAttribute)kCGLRendererGenericFloatID,
            (CGLPixelFormatAttribute)0
        };
        if (CGLChoosePixelFormat(fallback, &pix, &npix) != kCGLNoError || !pix) {
            return false;
        }
    }
    if (CGLCreateContext(pix, NULL, &g_cgl) != kCGLNoError || !g_cgl) {
        CGLDestroyPixelFormat(pix);
        return false;
    }
    CGLDestroyPixelFormat(pix);
    CGLSetCurrentContext(g_cgl);

    glGenFramebuffers(1, &g_fbo);
    glGenTextures(1, &g_fbo_tex);
    glBindTexture(GL_TEXTURE_2D, g_fbo_tex);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, width, height, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
    glBindFramebuffer(GL_FRAMEBUFFER, g_fbo);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, g_fbo_tex, 0);
    *out_fbo = g_fbo;
    return glCheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
}

void kanso_macos_headless_readback(int width, int height, uint8_t* out_rgba_topdown) {
    uint8_t* tmp = (uint8_t*)malloc((size_t)width * (size_t)height * 4);
    glBindFramebuffer(GL_FRAMEBUFFER, g_fbo);
    glFinish();
    glReadPixels(0, 0, width, height, GL_RGBA, GL_UNSIGNED_BYTE, tmp);
    size_t row = (size_t)width * 4;
    for (int y = 0; y < height; y++) {
        memcpy(out_rgba_topdown + (size_t)y * row, tmp + (size_t)(height - 1 - y) * row, row);
    }
    free(tmp);
}

void kanso_macos_headless_shutdown(void) {
    if (g_fbo) { glDeleteFramebuffers(1, &g_fbo); g_fbo = 0; }
    if (g_fbo_tex) { glDeleteTextures(1, &g_fbo_tex); g_fbo_tex = 0; }
    if (g_cgl) {
        CGLSetCurrentContext(NULL);
        CGLDestroyContext(g_cgl);
        g_cgl = NULL;
    }
}

// Interactive window callbacks into Rust
typedef void (*KansoTickFn)(void* ctx, int width, int height, const int* keys, int key_count, float tap_x, float tap_y, bool has_tap);

@interface KansoGlView : NSOpenGLView
@property (nonatomic, assign) void* ctx;
@property (nonatomic, assign) KansoTickFn tick;
@end

@implementation KansoGlView {
    int _pendingKeys[32];
    int _keyCount;
    bool _hasTap;
    float _tapX, _tapY;
    NSTimer* _timer;
}

- (BOOL)acceptsFirstResponder { return YES; }

- (void)prepareOpenGL {
    [super prepareOpenGL];
    GLint swap = 1;
    [[self openGLContext] setValues:&swap forParameter:NSOpenGLCPSwapInterval];
    _timer = [NSTimer scheduledTimerWithTimeInterval:1.0/60.0 target:self selector:@selector(onTimer) userInfo:nil repeats:YES];
}

- (void)onTimer { [self setNeedsDisplay:YES]; }

- (void)pushKey:(int)code {
    if (_keyCount < 32) _pendingKeys[_keyCount++] = code;
}

- (void)keyDown:(NSEvent *)event {
    switch ([event keyCode]) {
        case 123: [self pushKey:1]; break; // Left
        case 124: [self pushKey:2]; break; // Right
        case 126: [self pushKey:3]; break; // Up
        case 125: [self pushKey:4]; break; // Down
        case 36: case 49: [self pushKey:5]; break; // Return/Space -> Activate (A)
        case 53: case 51: [self pushKey:6]; break; // Esc/Backspace -> Back (B)
        case 16: case 5: [self pushKey:7]; break; // Y / G -> Game Details
        case 7: [self pushKey:8]; break; // X -> Play
        case 12: [self pushKey:9]; break; // Q -> PrevTab (L)
        case 14: [self pushKey:10]; break; // E -> NextTab (R)
        case 48: [self pushKey:11]; break; // Tab -> Toggle Home/CoverFlow
        case 1: [self pushKey:12]; break; // S -> Settings (+)
        default: break;
    }
}

- (void)mouseDown:(NSEvent *)event {
    NSPoint p = [self convertPoint:[event locationInWindow] fromView:nil];
    NSSize b = [self bounds].size;
    _tapX = (float)p.x;
    _tapY = (float)(b.height - p.y);
    _hasTap = true;
}

- (void)drawRect:(NSRect)dirtyRect {
    [[self openGLContext] makeCurrentContext];
    NSRect backing = [self convertRectToBacking:[self bounds]];
    if (self.tick) {
        self.tick(self.ctx, (int)backing.size.width, (int)backing.size.height, _pendingKeys, _keyCount, _tapX, _tapY, _hasTap);
    }
    _keyCount = 0;
    _hasTap = false;
    [[self openGLContext] flushBuffer];
}
@end

void kanso_macos_run_window(void* ctx, KansoTickFn on_init, KansoTickFn on_tick) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];

        NSRect frame = NSMakeRect(0, 0, 1280, 720);
        NSWindow* win = [[NSWindow alloc]
            initWithContentRect:frame
            styleMask:(NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskResizable | NSWindowStyleMaskMiniaturizable)
            backing:NSBackingStoreBuffered
            defer:NO];
        [win setTitle:@"Kanso — Preview"];
        [win center];

        NSOpenGLPixelFormatAttribute attrs[] = {
            NSOpenGLPFAOpenGLProfile, NSOpenGLProfileVersion3_2Core,
            NSOpenGLPFAColorSize, 24,
            NSOpenGLPFAAlphaSize, 8,
            NSOpenGLPFADoubleBuffer,
            NSOpenGLPFAAccelerated,
            0
        };
        NSOpenGLPixelFormat* pf = [[NSOpenGLPixelFormat alloc] initWithAttributes:attrs];
        KansoGlView* view = [[KansoGlView alloc] initWithFrame:frame pixelFormat:pf];
        [view setWantsBestResolutionOpenGLSurface:YES];
        view.ctx = ctx;
        view.tick = on_tick;

        [[view openGLContext] makeCurrentContext];
        if (on_init) {
            on_init(ctx, 1280, 720, NULL, 0, 0, 0, false);
        }

        [win setContentView:view];
        [win makeKeyAndOrderFront:nil];
        [win makeFirstResponder:view];
        [NSApp activateIgnoringOtherApps:YES];
        [NSApp run];
    }
}
