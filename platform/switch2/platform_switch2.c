// Switch 2 (libounce + EGL + GLES2 + POSIX sdmc:/) host for Kanso.

#include <EGL/egl.h>
#include <GLES2/gl2.h>
#include <switch.h>
#include "../common/kanso_unpack.h"
#include "mtp/kanso_mtp_bridge.h"

#include <dirent.h>
#include <errno.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

// Keep Horizon OS's black Nintendo / Switch launch logo active until Kanso finishes initial loading.
bool __nx_applet_auto_notifyrunning = false;
extern bool kanso_is_ready(const void* ctx);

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
} GlApi;

typedef struct {
    bool (*exists)(const char*);
    bool (*is_dir)(const char*);
    void (*read_dir)(const char*, void*, void (*)(void*, const char*, bool, uint64_t));
    uint8_t* (*read_file)(const char*, size_t*);
    uint8_t* (*read_range)(const char*, uint64_t, size_t, size_t*);
    void (*free_buf)(uint8_t*);
    bool (*write_file)(const char*, const uint8_t*, size_t);
    bool (*create_dir_all)(const char*);
    bool (*remove_file)(const char*);
    bool (*remove_dir_all)(const char*);
    bool (*rename)(const char*, const char*);
} CFsVtable;

typedef struct {
    void (*log)(const char*);
    uint64_t (*current_program_id)(void);
    int32_t (*launch_application)(uint64_t);
    int32_t (*launch_homebrew)(const char*, const char*);
    void (*request_exit)(void);
    int32_t (*start_unpack)(const char*, const char*, const char*);
    bool (*poll_unpack)(int32_t*, uint64_t*, uint64_t*, char*, size_t, char*, size_t, char*, size_t);
    void (*cancel_unpack)(void);
    uint64_t (*pick_donor_tid)(uint64_t, bool);
    bool (*submit_cover_decode)(uint32_t, size_t, const char*, const uint8_t*, size_t);
    bool (*poll_cover_decode)(uint32_t*, size_t*, uint32_t*, uint32_t*, size_t*, uint8_t**);
    void (*set_usb_mtp_enabled)(bool);
    bool (*poll_usb_mtp)(int32_t*, uint32_t*, int32_t*, uint64_t*, uint64_t*, uint32_t*, uint32_t*, char*, size_t);
    uint8_t* (*read_donor_npdm)(uint64_t, size_t*);
    void (*free_buf)(uint8_t*);
} CSysVtable;

typedef struct {
    float dt;
    int32_t width;
    int32_t height;
    uint8_t clock_hour;
    uint8_t clock_minute;
    uint8_t controllers_connected;
    int8_t battery_percent;
    bool charging;
    bool is_handheld;
    const uint8_t* events;
    size_t event_count;
    bool has_tap;
    float tap_x;
    float tap_y;
    bool touch_down;
    float touch_x;
    float touch_y;
} CFrameInput;

extern void* kanso_create(const CFsVtable* fs_vt, const CSysVtable* sys_vt, const GlApi* gl);
extern void kanso_frame(void* ctx, const CFrameInput* input);
extern void kanso_destroy(void* ctx);
extern uint8_t* kanso_decode_image_rgba(const uint8_t* bytes, size_t len, uint32_t* out_w, uint32_t* out_h, size_t* out_len);

static bool g_should_exit = false;

static void to_sd_path(const char* in, char* out, size_t cap) {
    if (!in || !out || cap == 0) return;
    if (strncmp(in, "sdmc:", 5) == 0) {
        snprintf(out, cap, "%s", in);
    } else if (in[0] == '/') {
        snprintf(out, cap, "sdmc:%s", in);
    } else {
        snprintf(out, cap, "sdmc:/%s", in);
    }
}

static bool fs_exists(const char* path) {
    char p[1024];
    to_sd_path(path, p, sizeof(p));
    struct stat st;
    return stat(p, &st) == 0;
}

static bool fs_is_dir(const char* path) {
    char p[1024];
    to_sd_path(path, p, sizeof(p));
    struct stat st;
    return stat(p, &st) == 0 && S_ISDIR(st.st_mode);
}

static void fs_read_dir(const char* path, void* ctx, void (*cb)(void*, const char*, bool, uint64_t)) {
    char p[1024];
    to_sd_path(path, p, sizeof(p));
    DIR* d = opendir(p);
    if (!d) return;
    struct dirent* ent;
    while ((ent = readdir(d)) != NULL) {
        if (strcmp(ent->d_name, ".") == 0 || strcmp(ent->d_name, "..") == 0) continue;
        if (ent->d_type == DT_DIR) {
            cb(ctx, ent->d_name, true, 0);
        } else if (ent->d_type == DT_REG || ent->d_type == DT_LNK) {
            cb(ctx, ent->d_name, false, 0);
        } else {
            char full[1280];
            snprintf(full, sizeof(full), "%s/%s", p, ent->d_name);
            struct stat st;
            if (stat(full, &st) == 0) {
                cb(ctx, ent->d_name, S_ISDIR(st.st_mode), (uint64_t)st.st_size);
            }
        }
    }
    closedir(d);
}

static uint8_t* fs_read_file(const char* path, size_t* out_len) {
    char p[1024];
    to_sd_path(path, p, sizeof(p));
    FILE* f = fopen(p, "rb");
    if (!f) return NULL;
    if (fseek(f, 0, SEEK_END) != 0) { fclose(f); return NULL; }
    long sz = ftell(f);
    if (sz < 0) { fclose(f); return NULL; }
    rewind(f);
    uint8_t* buf = (uint8_t*)malloc((size_t)(sz > 0 ? sz : 1));
    if (!buf) { fclose(f); return NULL; }
    size_t got = sz > 0 ? fread(buf, 1, (size_t)sz, f) : 0;
    fclose(f);
    *out_len = got;
    return buf;
}

static uint8_t* fs_read_range(const char* path, uint64_t offset, size_t len, size_t* out_len) {
    if (len == 0) return NULL;
    char p[1024];
    to_sd_path(path, p, sizeof(p));
    FILE* f = fopen(p, "rb");
    if (!f) return NULL;
    if (fseeko(f, (off_t)offset, SEEK_SET) != 0) { fclose(f); return NULL; }
    uint8_t* buf = (uint8_t*)malloc(len);
    if (!buf) { fclose(f); return NULL; }
    size_t got = fread(buf, 1, len, f);
    fclose(f);
    if (got == 0) { free(buf); return NULL; }
    *out_len = got;
    return buf;
}

static void fs_free_buf(uint8_t* buf) {
    free(buf);
}

static bool fs_write_file(const char* path, const uint8_t* data, size_t len) {
    char p[1024];
    to_sd_path(path, p, sizeof(p));
    FILE* f = fopen(p, "wb");
    if (!f) return false;
    size_t wrote = len > 0 ? fwrite(data, 1, len, f) : 0;
    fclose(f);
    return wrote == len;
}

static bool fs_create_dir_all(const char* path) {
    char p[1024];
    to_sd_path(path, p, sizeof(p));
    size_t len = strlen(p);
    if (len == 0) return false;
    for (char* c = p + 6; *c; c++) { // skip "sdmc:/"
        if (*c == '/') {
            *c = '\0';
            mkdir(p, 0777);
            *c = '/';
        }
    }
    return mkdir(p, 0777) == 0 || errno == EEXIST || fs_is_dir(path);
}

static bool fs_remove_file(const char* path) {
    char p[1024];
    to_sd_path(path, p, sizeof(p));
    return unlink(p) == 0;
}

static bool remove_dir_recursive_sd(const char* p) {
    DIR* d = opendir(p);
    if (!d) return unlink(p) == 0;
    struct dirent* ent;
    while ((ent = readdir(d)) != NULL) {
        if (strcmp(ent->d_name, ".") == 0 || strcmp(ent->d_name, "..") == 0) continue;
        char child[1280];
        snprintf(child, sizeof(child), "%s/%s", p, ent->d_name);
        struct stat st;
        if (stat(child, &st) == 0 && S_ISDIR(st.st_mode)) {
            remove_dir_recursive_sd(child);
        } else {
            unlink(child);
        }
    }
    closedir(d);
    return rmdir(p) == 0;
}

static bool fs_remove_dir_all(const char* path) {
    char p[1024];
    to_sd_path(path, p, sizeof(p));
    return remove_dir_recursive_sd(p);
}

static bool fs_rename(const char* from, const char* to) {
    char f[1024], t[1024];
    to_sd_path(from, f, sizeof(f));
    to_sd_path(to, t, sizeof(t));
    return rename(f, t) == 0;
}

static void sys_log(const char* msg) {
    (void)msg;
}

static uint64_t sys_current_program_id(void) {
    u64 pid = 0;
    if (R_SUCCEEDED(svcGetInfo(&pid, InfoType_ProgramId, CUR_PROCESS_HANDLE, 0))) {
        return (uint64_t)pid;
    }
    return 0;
}

static uint64_t sys_pick_donor_tid(uint64_t game_tid, bool is_switch2) {
    uint8_t want_hi = (is_switch2 || ((game_tid >> 56) == 0x04)) ? 0x04 : 0x01;
    uint64_t host = sys_current_program_id();
    if (host >= 0x0100000000010000ULL && (uint8_t)(host >> 56) == want_hi) {
        return host;
    }

    if (R_FAILED(nsInitialize())) return 0;
    NsApplicationRecord recs[64];
    s32 offset = 0;
    int scanned = 0;
    uint64_t best = 0;
    uint64_t self_match = 0;

    while (scanned < 512 && best == 0) {
        s32 got = 0;
        if (R_FAILED(nsListApplicationRecord(recs, 64, offset, &got)) || got <= 0) break;
        for (s32 i = 0; i < got && scanned < 512; i++, scanned++) {
            uint64_t id = recs[i].application_id;
            if (id < 0x0100000000010000ULL || (uint8_t)(id >> 56) != want_hi) continue;
            NsApplicationContentMetaStatus st[16];
            s32 st_n = 0;
            if (R_FAILED(nsListApplicationContentMetaStatus(id, 0, st, 16, &st_n))) continue;
            bool installed = false;
            for (s32 j = 0; j < st_n; j++) {
                if (st[j].meta_type == NcmContentMetaType_Application &&
                    (st[j].storageID == NcmStorageId_BuiltInUser ||
                     st[j].storageID == NcmStorageId_SdCard)) {
                    installed = true;
                    break;
                }
            }
            if (!installed) continue;
            if ((id & ~0xFFFULL) != (game_tid & ~0xFFFULL)) {
                best = id;
                break;
            } else if (self_match == 0) {
                self_match = id;
            }
        }
        offset += got;
    }
    nsExit();
    return best ? best : self_match;
}

static NcmStorageId infer_storage_from_nca_path(const char* path, NcmStorageId fallback) {
    if (!path) return fallback;
    if (strncmp(path, "@SdCardContent", 14) == 0) return NcmStorageId_SdCard;
    if (strncmp(path, "@UserContent", 12) == 0) return NcmStorageId_BuiltInUser;
    if (strncmp(path, "@GameCardContent", 16) == 0) return NcmStorageId_GameCard;
    return fallback;
}

static uint8_t* sys_read_donor_npdm(uint64_t donor_tid, size_t* out_len) {
    if (out_len) *out_len = 0;
    if (donor_tid < 0x0100000000010000ULL) return NULL;

    char path[FS_MAX_PATH] = {0};
    NcmStorageId storage_id = NcmStorageId_BuiltInUser;
    bool resolved = false;
    Result lr_rc = lrInitialize();
    Result reg_rc = 0;
    Result loc_rc = 0;
    Result ldr_rc = 0;
    Result code_rc = 0;
    Result open_rc = 0;
    Result sz_rc = 0;
    Result rd_rc = 0;
    s64 npdm_sz = 0;
    u64 got = 0;

    if (R_SUCCEEDED(lr_rc)) {
        LrRegisteredLocationResolver reg;
        reg_rc = lrOpenRegisteredLocationResolver(&reg);
        if (R_SUCCEEDED(reg_rc)) {
            reg_rc = lrRegLrResolveProgramPath(&reg, donor_tid, path);
            if (R_SUCCEEDED(reg_rc) && path[0] != '\0') {
                storage_id = infer_storage_from_nca_path(path, NcmStorageId_BuiltInUser);
                resolved = true;
            }
            serviceClose(&reg.s);
        }
        if (!resolved) {
            static const NcmStorageId storages[3] = {
                NcmStorageId_SdCard,
                NcmStorageId_BuiltInUser,
                NcmStorageId_GameCard
            };
            for (int i = 0; i < 3 && !resolved; i++) {
                LrLocationResolver lr;
                loc_rc = lrOpenLocationResolver(storages[i], &lr);
                if (R_SUCCEEDED(loc_rc)) {
                    loc_rc = lrLrResolveProgramPath(&lr, donor_tid, path);
                    if (R_SUCCEEDED(loc_rc) && path[0] != '\0') {
                        storage_id = infer_storage_from_nca_path(path, storages[i]);
                        resolved = true;
                    }
                    serviceClose(&lr.s);
                }
            }
        }
        lrExit();
    }

    uint8_t* out_buf = NULL;
    if (resolved && path[0] != '\0') {
        ldr_rc = fsldrInitialize();
        if (R_SUCCEEDED(ldr_rc)) {
            FsCodeInfo code_info;
            FsFileSystem code_fs;
            code_rc = fsldrOpenCodeFileSystem(&code_info, donor_tid, storage_id, path, FsContentAttributes_None, &code_fs);
            if (R_SUCCEEDED(code_rc)) {
                FsFile file;
                open_rc = fsFsOpenFile(&code_fs, "/main.npdm", FsOpenMode_Read, &file);
                if (R_SUCCEEDED(open_rc)) {
                    sz_rc = fsFileGetSize(&file, &npdm_sz);
                    if (R_SUCCEEDED(sz_rc) && npdm_sz >= 0x80 && npdm_sz <= 0x4000) {
                        uint8_t* tmp = (uint8_t*)malloc((size_t)npdm_sz);
                        if (tmp) {
                            rd_rc = fsFileRead(&file, 0, tmp, (u64)npdm_sz, FsReadOption_None, &got);
                            if (R_SUCCEEDED(rd_rc) && got >= 0x80 && memcmp(tmp, "META", 4) == 0) {
                                out_buf = tmp;
                                if (out_len) *out_len = (size_t)got;
                            } else {
                                free(tmp);
                            }
                        }
                    }
                    fsFileClose(&file);
                }
                fsFsClose(&code_fs);
            }
            fsldrExit();
        }
    }

    fs_create_dir_all("/kanso");
    fs_create_dir_all("/kanso/donor_npdm");
    char log_buf[1024];
    int log_n = snprintf(
        log_buf,
        sizeof(log_buf),
        "donor=%016llx resolved=%d storage=%u path=%s lr=0x%x reg=0x%x loc=0x%x ldr=0x%x code=0x%x open=0x%x sz_rc=0x%x sz=%lld rd=0x%x got=%llu ok=%d\n",
        (unsigned long long)donor_tid,
        resolved ? 1 : 0,
        (unsigned)storage_id,
        path[0] ? path : "(empty)",
        (unsigned)lr_rc,
        (unsigned)reg_rc,
        (unsigned)loc_rc,
        (unsigned)ldr_rc,
        (unsigned)code_rc,
        (unsigned)open_rc,
        (unsigned)sz_rc,
        (long long)npdm_sz,
        (unsigned)rd_rc,
        (unsigned long long)got,
        out_buf != NULL ? 1 : 0
    );
    if (log_n > 0) {
        size_t wn = (size_t)(log_n < (int)sizeof(log_buf) ? log_n : (int)sizeof(log_buf) - 1);
        fs_write_file("/kanso/donor_npdm/last.log", (const uint8_t*)log_buf, wn);
    }

    return out_buf;
}

static int32_t sys_launch_application(uint64_t title_id) {
    uint64_t host = sys_current_program_id();
    Result rc = MAKERESULT(Module_Libnx, LibnxError_NotFound);
    if (host != 0 && (title_id & ~0xFFFULL) == (host & ~0xFFFULL)) {
        kanso_usb_mtp_shutdown();
        rc = appletRestartProgram(NULL, 0);
        if (R_SUCCEEDED(rc)) {
            g_should_exit = true;
            return 0;
        }
    }
    kanso_usb_mtp_shutdown();
    rc = appletRequestLaunchApplication(title_id, NULL);
    if (R_SUCCEEDED(rc)) {
        g_should_exit = true;
        return 0;
    }
    return (int32_t)rc;
}

static int32_t sys_launch_homebrew(const char* path, const char* argv) {
    if (!envHasNextLoad()) {
        return -2;
    }
    kanso_usb_mtp_shutdown();
    char sd_path[1024];
    to_sd_path(path, sd_path, sizeof(sd_path));
    char final_argv[2048];
    if (!argv || !argv[0] || strcmp(argv, path) == 0 || strcmp(argv, sd_path) == 0) {
        snprintf(final_argv, sizeof(final_argv), "\"%s\"", sd_path);
    } else {
        snprintf(final_argv, sizeof(final_argv), "%s", argv);
    }
    Result rc = envSetNextLoad(sd_path, final_argv);
    fs_create_dir_all("/kanso");
    char launch_log[2048];
    int log_n = snprintf(
        launch_log,
        sizeof(launch_log),
        "host=%016llx path=%s argv=%s rc=0x%x\n",
        (unsigned long long)sys_current_program_id(),
        sd_path,
        final_argv,
        (unsigned)rc
    );
    if (log_n > 0) {
        size_t wn = (size_t)(log_n < (int)sizeof(launch_log) ? log_n : (int)sizeof(launch_log) - 1);
        fs_write_file("/kanso/launch.log", (const uint8_t*)launch_log, wn);
    }
    if (R_SUCCEEDED(rc)) {
        g_should_exit = true;
        return 0;
    }
    return (int32_t)rc;
}

static void sys_request_exit(void) {
    g_should_exit = true;
}

static Mutex g_unpack_mtx;
static Thread g_unpack_thread;
static bool g_unpack_thread_alive = false;
static KansoUnpackProgress g_unpack_prog;
static volatile int g_unpack_cancel = 0;
static char g_unpack_base[1024];
static char g_unpack_upd[1024];
static bool g_unpack_has_upd = false;
static char g_unpack_out[1024];

static void unpack_worker_fn(void* arg) {
    (void)arg;
    kanso_unpack_run(
        g_unpack_base,
        g_unpack_has_upd ? g_unpack_upd : NULL,
        g_unpack_out,
        NULL,
        "sdmc:",
        &g_unpack_prog,
        &g_unpack_cancel
    );
}

static int32_t sys_start_unpack(const char* base_path, const char* update_path, const char* out_dir) {
    if (!base_path || !out_dir) return -1;
    mutexLock(&g_unpack_mtx);
    if (g_unpack_thread_alive && g_unpack_prog.state == KANSO_UNPACK_RUNNING) {
        mutexUnlock(&g_unpack_mtx);
        return -2;
    }
    if (g_unpack_thread_alive) {
        threadWaitForExit(&g_unpack_thread);
        threadClose(&g_unpack_thread);
        g_unpack_thread_alive = false;
    }
    snprintf(g_unpack_base, sizeof(g_unpack_base), "%s", base_path);
    if (update_path && update_path[0]) {
        snprintf(g_unpack_upd, sizeof(g_unpack_upd), "%s", update_path);
        g_unpack_has_upd = true;
    } else {
        g_unpack_upd[0] = '\0';
        g_unpack_has_upd = false;
    }
    snprintf(g_unpack_out, sizeof(g_unpack_out), "%s", out_dir);
    memset(&g_unpack_prog, 0, sizeof(g_unpack_prog));
    g_unpack_prog.state = KANSO_UNPACK_RUNNING;
    snprintf(g_unpack_prog.phase, sizeof(g_unpack_prog.phase), "Starting...");
    snprintf(g_unpack_prog.out_dir, sizeof(g_unpack_prog.out_dir), "%s", out_dir);
    g_unpack_cancel = 0;

    Result rc = threadCreate(&g_unpack_thread, unpack_worker_fn, NULL, NULL, 0x40000, 0x2C, -2);
    if (R_SUCCEEDED(rc)) {
        rc = threadStart(&g_unpack_thread);
        if (R_SUCCEEDED(rc)) {
            g_unpack_thread_alive = true;
        } else {
            threadClose(&g_unpack_thread);
        }
    }
    if (R_FAILED(rc)) {
        g_unpack_prog.state = KANSO_UNPACK_FAILED;
        snprintf(g_unpack_prog.error, sizeof(g_unpack_prog.error), "threadCreate failed: 0x%x", rc);
    }
    mutexUnlock(&g_unpack_mtx);
    return R_SUCCEEDED(rc) ? 0 : (int32_t)rc;
}

static bool sys_poll_unpack(
    int32_t* out_state,
    uint64_t* out_done,
    uint64_t* out_total,
    char* out_phase,
    size_t phase_cap,
    char* out_err,
    size_t err_cap,
    char* out_dir,
    size_t dir_cap
) {
    mutexLock(&g_unpack_mtx);
    int32_t st = g_unpack_prog.state;
    if (st == KANSO_UNPACK_IDLE) {
        mutexUnlock(&g_unpack_mtx);
        return false;
    }
    if (out_state) *out_state = st;
    if (out_done) *out_done = g_unpack_prog.bytes_done;
    if (out_total) *out_total = g_unpack_prog.bytes_total;
    if (out_phase && phase_cap > 0) snprintf(out_phase, phase_cap, "%s", g_unpack_prog.phase);
    if (out_err && err_cap > 0) snprintf(out_err, err_cap, "%s", g_unpack_prog.error);
    if (out_dir && dir_cap > 0) snprintf(out_dir, dir_cap, "%s", g_unpack_prog.out_dir);
    if (st == KANSO_UNPACK_DONE || st == KANSO_UNPACK_FAILED || st == KANSO_UNPACK_CANCELLED) {
        if (g_unpack_thread_alive) {
            threadWaitForExit(&g_unpack_thread);
            threadClose(&g_unpack_thread);
            g_unpack_thread_alive = false;
        }
        g_unpack_prog.state = KANSO_UNPACK_IDLE;
    }
    mutexUnlock(&g_unpack_mtx);
    return true;
}

static void sys_cancel_unpack(void) {
    g_unpack_cancel = 1;
}

static Mutex g_cover_mtx;
static CondVar g_cover_cv;
static Thread g_cover_thread;
static bool g_cover_thread_alive = false;
static bool g_cover_stop = false;
static bool g_cover_busy = false;
static bool g_cover_job_pending = false;
static uint32_t g_cover_job_gen = 0;
static size_t g_cover_job_slot = 0;
static char g_cover_job_path[1024];
static uint8_t* g_cover_job_embedded = NULL;
static size_t g_cover_job_embedded_len = 0;
static bool g_cover_result_ready = false;
static uint32_t g_cover_res_gen = 0;
static size_t g_cover_res_slot = 0;
static uint32_t g_cover_res_w = 0;
static uint32_t g_cover_res_h = 0;
static uint8_t* g_cover_res_ptr = NULL;
static size_t g_cover_res_len = 0;

static void cover_worker_fn(void* arg) {
    (void)arg;
    for (;;) {
        mutexLock(&g_cover_mtx);
        while (!g_cover_job_pending && !g_cover_stop) {
            condvarWait(&g_cover_cv, &g_cover_mtx);
        }
        if (g_cover_stop) {
            mutexUnlock(&g_cover_mtx);
            break;
        }
        uint32_t gen = g_cover_job_gen;
        size_t slot = g_cover_job_slot;
        char path[1024];
        snprintf(path, sizeof(path), "%s", g_cover_job_path);
        uint8_t* embedded = g_cover_job_embedded;
        size_t embedded_len = g_cover_job_embedded_len;
        g_cover_job_embedded = NULL;
        g_cover_job_embedded_len = 0;
        g_cover_job_pending = false;
        mutexUnlock(&g_cover_mtx);

        uint32_t w = 0, h = 0;
        size_t out_len = 0;
        uint8_t* rgba = NULL;

        if (path[0]) {
            size_t file_len = 0;
            uint8_t* raw = fs_read_file(path, &file_len);
            if (raw) {
                if (file_len > 0) {
                    rgba = kanso_decode_image_rgba(raw, file_len, &w, &h, &out_len);
                }
                free(raw);
            }
        }
        if (!rgba && embedded && embedded_len > 0) {
            rgba = kanso_decode_image_rgba(embedded, embedded_len, &w, &h, &out_len);
        }
        if (embedded) {
            free(embedded);
        }

        mutexLock(&g_cover_mtx);
        if (g_cover_res_ptr) {
            free(g_cover_res_ptr);
        }
        g_cover_res_gen = gen;
        g_cover_res_slot = slot;
        g_cover_res_w = w;
        g_cover_res_h = h;
        g_cover_res_ptr = rgba;
        g_cover_res_len = out_len;
        g_cover_busy = false;
        g_cover_result_ready = true;
        mutexUnlock(&g_cover_mtx);
    }
}

static bool sys_submit_cover_decode(uint32_t gen, size_t slot, const char* path, const uint8_t* embedded, size_t embedded_len) {
    mutexLock(&g_cover_mtx);
    if (!g_cover_thread_alive || g_cover_busy || g_cover_job_pending || g_cover_result_ready) {
        mutexUnlock(&g_cover_mtx);
        return false;
    }
    uint8_t* emb_copy = NULL;
    if (embedded && embedded_len > 0) {
        emb_copy = (uint8_t*)malloc(embedded_len);
        if (emb_copy) {
            memcpy(emb_copy, embedded, embedded_len);
        }
    }
    g_cover_job_gen = gen;
    g_cover_job_slot = slot;
    if (path && path[0]) {
        snprintf(g_cover_job_path, sizeof(g_cover_job_path), "%s", path);
    } else {
        g_cover_job_path[0] = '\0';
    }
    g_cover_job_embedded = emb_copy;
    g_cover_job_embedded_len = emb_copy ? embedded_len : 0;
    g_cover_busy = true;
    g_cover_job_pending = true;
    condvarWakeOne(&g_cover_cv);
    mutexUnlock(&g_cover_mtx);
    return true;
}

static bool sys_poll_cover_decode(uint32_t* out_gen, size_t* out_slot, uint32_t* out_w, uint32_t* out_h, size_t* out_len, uint8_t** out_ptr) {
    mutexLock(&g_cover_mtx);
    if (!g_cover_result_ready) {
        mutexUnlock(&g_cover_mtx);
        return false;
    }
    if (out_gen) *out_gen = g_cover_res_gen;
    if (out_slot) *out_slot = g_cover_res_slot;
    if (out_w) *out_w = g_cover_res_w;
    if (out_h) *out_h = g_cover_res_h;
    if (out_len) *out_len = g_cover_res_len;
    if (out_ptr) *out_ptr = g_cover_res_ptr;
    g_cover_res_ptr = NULL;
    g_cover_res_len = 0;
    g_cover_res_w = 0;
    g_cover_res_h = 0;
    g_cover_result_ready = false;
    mutexUnlock(&g_cover_mtx);
    return true;
}

static void fill_gles_api(GlApi* t) {
    memset(t, 0, sizeof(*t));
    t->is_gles = true;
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
    t->gen_vertex_arrays = NULL;
    t->bind_vertex_array = NULL;
    t->get_error = (const void*)glGetError;
    t->generate_mipmap = (const void*)glGenerateMipmap;
}

int main(int argc, char* argv[]) {
    (void)argc;
    (void)argv;

    u32 cur_w = 1920;
    u32 cur_h = 1080;

    padConfigureInput(1, HidNpadStyleSet_NpadStandard);
    PadState pad;
    padInitializeDefault(&pad);
    hidInitializeTouchScreen();
    bool has_psm = R_SUCCEEDED(psmInitialize());

    EGLDisplay display = eglGetDisplay(EGL_DEFAULT_DISPLAY);
    if (display == EGL_NO_DISPLAY) return 1;
    if (!eglInitialize(display, NULL, NULL)) return 1;
    eglBindAPI(EGL_OPENGL_ES_API);

    const EGLint cfg_attrs[] = {
        EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT,
        EGL_SURFACE_TYPE, EGL_WINDOW_BIT,
        EGL_RED_SIZE, 8,
        EGL_GREEN_SIZE, 8,
        EGL_BLUE_SIZE, 8,
        EGL_ALPHA_SIZE, 8,
        EGL_NONE
    };
    EGLConfig cfg;
    EGLint ncfg = 0;
    if (!eglChooseConfig(display, cfg_attrs, &cfg, 1, &ncfg) || ncfg < 1) return 1;

    NWindow* win = nwindowGetDefault();
    nwindowSetModeDimensions(win, 1920, 1080, 0, 0);
    nwindowSetFrameRates(win, 120, 60, true);
    u32 win_w = cur_w, win_h = cur_h;
    nwindowGetDimensions(win, &win_w, &win_h);
    if (appletGetOperationMode() == AppletOperationMode_Console && (win_w < 1920 || win_h < 1080)) {
        nwindowSetModeDimensions(win, 1920, 1080, 1920, 1080);
        nwindowGetDimensions(win, &win_w, &win_h);
    }
    EGLSurface surface = eglCreateWindowSurface(display, cfg, (EGLNativeWindowType)win, NULL);
    if (surface == EGL_NO_SURFACE) return 1;
    cur_w = win_w;
    cur_h = win_h;
    EGLint sw = 0, sh = 0;
    if (eglQuerySurface(display, surface, EGL_WIDTH, &sw) &&
        eglQuerySurface(display, surface, EGL_HEIGHT, &sh) &&
        sw > 0 && sh > 0) {
        cur_w = (u32)sw;
        cur_h = (u32)sh;
    }

    const EGLint ctx_attrs[] = { EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE };
    EGLContext egl_ctx = eglCreateContext(display, cfg, EGL_NO_CONTEXT, ctx_attrs);
    if (egl_ctx == EGL_NO_CONTEXT) return 1;
    if (!eglMakeCurrent(display, surface, surface, egl_ctx)) return 1;
    eglSwapInterval(display, 1);

    CFsVtable fs_vt = {
        fs_exists, fs_is_dir, fs_read_dir, fs_read_file, fs_read_range, fs_free_buf,
        fs_write_file, fs_create_dir_all, fs_remove_file, fs_remove_dir_all, fs_rename
    };
    mutexInit(&g_unpack_mtx);
    mutexInit(&g_cover_mtx);
    condvarInit(&g_cover_cv);
    if (R_SUCCEEDED(threadCreate(&g_cover_thread, cover_worker_fn, NULL, NULL, 0x40000, 0x32, -2))) {
        if (R_SUCCEEDED(threadStart(&g_cover_thread))) {
            g_cover_thread_alive = true;
        } else {
            threadClose(&g_cover_thread);
        }
    }
    CSysVtable sys_vt = {
        sys_log, sys_current_program_id, sys_launch_application, sys_launch_homebrew, sys_request_exit,
        sys_start_unpack, sys_poll_unpack, sys_cancel_unpack, sys_pick_donor_tid,
        sys_submit_cover_decode, sys_poll_cover_decode,
        kanso_usb_mtp_set_enabled, kanso_usb_mtp_poll,
        sys_read_donor_npdm, fs_free_buf
    };
    GlApi gl_api;
    fill_gles_api(&gl_api);

    void* ctx = kanso_create(&fs_vt, &sys_vt, &gl_api);

    u64 prev_tick = armGetSystemTick();
    int stick_dir_x = 0, stick_dir_y = 0;
    float stick_timer_x = 0.0f, stick_timer_y = 0.0f;
    bool prev_touch_down = false;
    float last_touch_x = 0.0f, last_touch_y = 0.0f;
    bool notified_running = false;
    float startup_elapsed = 0.0f;

    while (appletMainLoop() && !g_should_exit) {
        u32 nw_w = win_w, nw_h = win_h;
        if (R_SUCCEEDED(nwindowGetDimensions(win, &nw_w, &nw_h)) &&
            nw_w > 0 && nw_h > 0 && (nw_w != win_w || nw_h != win_h)) {
            if (appletGetOperationMode() == AppletOperationMode_Console && (nw_w < 1920 || nw_h < 1080)) {
                nwindowSetModeDimensions(win, 1920, 1080, 1920, 1080);
                nwindowGetDimensions(win, &nw_w, &nw_h);
            }
            eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
            eglDestroySurface(display, surface);
            surface = eglCreateWindowSurface(display, cfg, (EGLNativeWindowType)win, NULL);
            if (surface == EGL_NO_SURFACE) break;
            eglMakeCurrent(display, surface, surface, egl_ctx);
            eglSwapInterval(display, 1);
            win_w = nw_w;
            win_h = nw_h;
            cur_w = win_w;
            cur_h = win_h;
            EGLint rsw = 0, rsh = 0;
            if (eglQuerySurface(display, surface, EGL_WIDTH, &rsw) &&
                eglQuerySurface(display, surface, EGL_HEIGHT, &rsh) &&
                rsw > 0 && rsh > 0) {
                cur_w = (u32)rsw;
                cur_h = (u32)rsh;
            }
        }
        u64 now_tick = armGetSystemTick();
        u64 ns = armTicksToNs(now_tick - prev_tick);
        prev_tick = now_tick;
        float dt = (float)((double)ns / 1e9);
        if (dt <= 0.0001f || dt > 0.1f) dt = 1.0f / 60.0f;

        padUpdate(&pad);
        u64 down = padGetButtonsDown(&pad);
        u64 held = padGetButtons(&pad);
        HidAnalogStickState stick = padGetStickPos(&pad, 0);

        uint8_t events[32];
        size_t ev_count = 0;
        #define PUSH_EV(code) do { if (ev_count < 32) events[ev_count++] = (code); } while (0)

        if (down & HidNpadButton_Left) PUSH_EV(1);
        if (down & HidNpadButton_Right) PUSH_EV(2);
        if (down & HidNpadButton_Up) PUSH_EV(3);
        if (down & HidNpadButton_Down) PUSH_EV(4);
        if (down & HidNpadButton_A) PUSH_EV(5);
        if (down & HidNpadButton_B) PUSH_EV(6);
        if (down & HidNpadButton_Y) PUSH_EV(7);
        if (down & HidNpadButton_X) PUSH_EV(8);
        if (down & (HidNpadButton_L | HidNpadButton_ZL)) PUSH_EV(9);
        if (down & (HidNpadButton_R | HidNpadButton_ZR)) PUSH_EV(10);
        if (down & HidNpadButton_Minus) PUSH_EV(11);
        if (down & HidNpadButton_Plus) PUSH_EV(12);

        // Unified D-Pad + left analog stick auto-repeat fast scroll
        int dir_x = (held & HidNpadButton_Right) ? 1 : ((held & HidNpadButton_Left) ? -1 : 0);
        if (dir_x == 0) {
            dir_x = stick.x > 16000 ? 1 : (stick.x < -16000 ? -1 : 0);
        }
        if (dir_x != 0) {
            if (dir_x != stick_dir_x) {
                bool dpad_just_pressed = (dir_x < 0 && (down & HidNpadButton_Left)) ||
                                         (dir_x > 0 && (down & HidNpadButton_Right));
                if (!dpad_just_pressed) {
                    PUSH_EV(dir_x < 0 ? 1 : 2);
                }
                stick_dir_x = dir_x;
                stick_timer_x = 0.28f;
            } else {
                stick_timer_x -= dt;
                if (stick_timer_x <= 0.0f) {
                    PUSH_EV(dir_x < 0 ? 1 : 2);
                    stick_timer_x = 0.11f;
                }
            }
        } else {
            stick_dir_x = 0;
        }

        int dir_y = (held & HidNpadButton_Up) ? 1 : ((held & HidNpadButton_Down) ? -1 : 0);
        if (dir_y == 0) {
            dir_y = stick.y > 16000 ? 1 : (stick.y < -16000 ? -1 : 0);
        }
        if (dir_y != 0) {
            if (dir_y != stick_dir_y) {
                bool dpad_just_pressed = (dir_y > 0 && (down & HidNpadButton_Up)) ||
                                         (dir_y < 0 && (down & HidNpadButton_Down));
                if (!dpad_just_pressed) {
                    PUSH_EV(dir_y > 0 ? 3 : 4);
                }
                stick_dir_y = dir_y;
                stick_timer_y = 0.28f;
            } else {
                stick_timer_y -= dt;
                if (stick_timer_y <= 0.0f) {
                    PUSH_EV(dir_y > 0 ? 3 : 4);
                    stick_timer_y = 0.11f;
                }
            }
        } else {
            stick_dir_y = 0;
        }

        // Continuous touch state (zero-init prevents stale stack counts; 0-sample polls keep current state)
        HidTouchScreenState touch_state = {0};
        if (hidGetTouchScreenStates(&touch_state, 1) > 0) {
            if (touch_state.count > 0) {
                prev_touch_down = true;
                last_touch_x = (float)touch_state.touches[0].x * ((float)cur_w / 1280.0f);
                last_touch_y = (float)touch_state.touches[0].y * ((float)cur_h / 720.0f);
            } else {
                prev_touch_down = false;
            }
        }

        time_t now_t = time(NULL);
        struct tm* tm_info = localtime(&now_t);
        uint8_t hr = tm_info ? (uint8_t)tm_info->tm_hour : 12;
        uint8_t mn = tm_info ? (uint8_t)tm_info->tm_min : 0;

        int8_t bat = -1;
        bool charging = false;
        if (has_psm) {
            u32 pct = 0;
            PsmChargerType ctype = PsmChargerType_Unconnected;
            if (R_SUCCEEDED(psmGetBatteryChargePercentage(&pct))) {
                bat = (int8_t)(pct > 100 ? 100 : pct);
            }
            if (R_SUCCEEDED(psmGetChargerType(&ctype))) {
                charging = ctype != PsmChargerType_Unconnected;
            }
        }

        bool is_handheld = (appletGetOperationMode() == AppletOperationMode_Handheld);

        CFrameInput frame_in = {
            .dt = dt,
            .width = (int32_t)cur_w,
            .height = (int32_t)cur_h,
            .clock_hour = hr,
            .clock_minute = mn,
            .controllers_connected = 1,
            .battery_percent = bat,
            .charging = charging,
            .is_handheld = is_handheld,
            .events = events,
            .event_count = ev_count,
            .has_tap = false,
            .tap_x = 0.0f,
            .tap_y = 0.0f,
            .touch_down = prev_touch_down,
            .touch_x = last_touch_x,
            .touch_y = last_touch_y,
        };
        kanso_frame(ctx, &frame_in);
        if (g_should_exit) break;
        eglSwapBuffers(display, surface);
        startup_elapsed += dt;
        if (!notified_running && (kanso_is_ready(ctx) || startup_elapsed >= 2.5f)) {
            appletNotifyRunning(NULL);
            notified_running = true;
        }
    }

    if (g_cover_thread_alive) {
        mutexLock(&g_cover_mtx);
        g_cover_stop = true;
        condvarWakeOne(&g_cover_cv);
        mutexUnlock(&g_cover_mtx);
        threadWaitForExit(&g_cover_thread);
        threadClose(&g_cover_thread);
        g_cover_thread_alive = false;
    }
    if (g_cover_job_embedded) {
        free(g_cover_job_embedded);
        g_cover_job_embedded = NULL;
    }
    if (g_cover_res_ptr) {
        free(g_cover_res_ptr);
        g_cover_res_ptr = NULL;
    }
    if (g_unpack_thread_alive) {
        g_unpack_cancel = 1;
        threadWaitForExit(&g_unpack_thread);
        threadClose(&g_unpack_thread);
        g_unpack_thread_alive = false;
    }
    kanso_usb_mtp_shutdown();
    kanso_destroy(ctx);
    glFinish();
    eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    eglDestroyContext(display, egl_ctx);
    eglDestroySurface(display, surface);
    eglTerminate(display);
    nwindowReleaseVi2Layer(win);
    if (has_psm) psmExit();
    return 0;
}
