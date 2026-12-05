#include "nnsdk_shims.h"

#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#include <switch.h>
#include <switch/nro.h>
#include <switch2/memory/heap.h>

#define RES_OK 0u
#define RES_FS_NOT_FOUND 0x000202u
#define RES_FS_ALREADY_EXISTS 0x000402u
#define RES_FS_ACCESS_DENIED 0x000E02u
#define RES_FS_INVALID_ARG 0x001202u
#define RES_OS_OUT_OF_MEMORY 0x000803u

#define MAX_OPEN_FILES 64
#define MAX_OPEN_DIRS 32
#define MAX_HEAP_BLOCKS 128

typedef struct {
    uint64_t handle;
} NnHandle;

typedef struct {
    uint64_t uid[2];
} NnUid;

typedef struct {
    char name[16];
} NnDisplayVersion;

typedef struct {
    uint32_t value;
} NnReadOption;

typedef struct {
    uint32_t flags;
} NnWriteOption;

typedef struct {
    bool in_use;
    bool is_romfs_bin;
    uint64_t romfs_offset;
    uint64_t size;
    int fd;
} FileSlot;

typedef struct {
    bool in_use;
    CRomFsDirItem* items;
    size_t count;
    size_t cursor;
} DirSlot;

typedef struct {
    bool in_use;
    uintptr_t addr;
    size_t size;
} HeapBlock;

static KansoGameRuntimeConfig g_cfg;
static KansoLinker* g_linker = NULL;
static KansoRomFsIndex* g_romfs = NULL;
static int g_romfs_fd = -1;
static char g_rom_mount[32] = "rom";
static bool g_rom_mounted = false;
static char g_save_mount[32] = "save";
static bool g_save_mounted = false;

static Mutex g_io_mtx;
static Mutex g_log_mtx;
static FILE* g_log_fp = NULL;

static FileSlot g_files[MAX_OPEN_FILES];
static DirSlot g_dirs[MAX_OPEN_DIRS];

static uintptr_t g_game_heap_base = 0;
static size_t g_game_heap_size = 0;
static size_t g_game_heap_used = 0;
static HeapBlock g_heap_blocks[MAX_HEAP_BLOCKS];

static void ensure_dir_tree(const char* dir) {
    char tmp[1024];
    snprintf(tmp, sizeof(tmp), "%s", dir);
    size_t len = strlen(tmp);
    if (len == 0) return;
    for (size_t i = 1; i < len; i++) {
        if (tmp[i] == '/') {
            tmp[i] = 0;
            mkdir(tmp, 0777);
            tmp[i] = '/';
        }
    }
    mkdir(tmp, 0777);
}

static void ensure_parent_dir(const char* filepath) {
    char tmp[1024];
    snprintf(tmp, sizeof(tmp), "%s", filepath);
    char* slash = strrchr(tmp, '/');
    if (slash) {
        *slash = 0;
        ensure_dir_tree(tmp);
    }
}

void kanso_shims_log(const char* fmt, ...) {
    if (!g_cfg.log_enabled || !g_log_fp) return;
    mutexLock(&g_log_mtx);
    va_list ap;
    va_start(ap, fmt);
    vfprintf(g_log_fp, fmt, ap);
    va_end(ap);
    fputc('\n', g_log_fp);
    fflush(g_log_fp);
    mutexUnlock(&g_log_mtx);
}

static intptr_t romfs_fd_read(void* ctx, uint64_t offset, uint8_t* buf, size_t len) {
    int fd = *(const int*)ctx;
    if (fd < 0) return -1;
    mutexLock(&g_io_mtx);
    off_t sk = lseek(fd, (off_t)offset, SEEK_SET);
    if (sk == (off_t)-1) {
        mutexUnlock(&g_io_mtx);
        return -1;
    }
    ssize_t n = read(fd, buf, len);
    mutexUnlock(&g_io_mtx);
    return (intptr_t)n;
}

void kanso_shims_init(const KansoGameRuntimeConfig* cfg, KansoLinker* linker) {
    mutexInit(&g_io_mtx);
    mutexInit(&g_log_mtx);
    memset(&g_files, 0, sizeof(g_files));
    memset(&g_dirs, 0, sizeof(g_dirs));
    memset(&g_heap_blocks, 0, sizeof(g_heap_blocks));
    g_cfg = *cfg;
    g_linker = linker;
    g_romfs = NULL;
    g_romfs_fd = -1;
    g_rom_mounted = false;
    g_save_mounted = false;
    g_game_heap_base = 0;
    g_game_heap_size = 0;
    g_game_heap_used = 0;

    if (g_cfg.log_enabled) {
        ensure_dir_tree("sdmc:/kanso");
        g_log_fp = fopen("sdmc:/kanso/loader.log", "w");
    }
    kanso_shims_log("kanso-loader starting game_dir=%s tid=%016llx ver=%s req_mem=%u MiB",
                    g_cfg.game_dir,
                    (unsigned long long)g_cfg.title_id,
                    g_cfg.display_version,
                    (unsigned)g_cfg.requested_memory_mb);
}

void kanso_shims_shutdown(void) {
    for (int i = 0; i < MAX_OPEN_FILES; i++) {
        if (g_files[i].in_use && !g_files[i].is_romfs_bin && g_files[i].fd >= 0) {
            close(g_files[i].fd);
        }
        g_files[i].in_use = false;
    }
    for (int i = 0; i < MAX_OPEN_DIRS; i++) {
        if (g_dirs[i].in_use && g_dirs[i].items) {
            free(g_dirs[i].items);
        }
        g_dirs[i].in_use = false;
    }
    if (g_romfs) {
        kanso_romfs_close(g_romfs);
        g_romfs = NULL;
    }
    if (g_romfs_fd >= 0) {
        close(g_romfs_fd);
        g_romfs_fd = -1;
    }
    if (g_game_heap_base != 0) {
        free((void*)g_game_heap_base);
        g_game_heap_base = 0;
        g_game_heap_size = 0;
    }
    if (g_log_fp) {
        fclose(g_log_fp);
        g_log_fp = NULL;
    }
}

bool kanso_shims_init_game_heap(uint32_t requested_mb, size_t* out_allocated_bytes) {
    size_t free_bytes = (size_t)heapGetFreeSize();
    const size_t reserve = 64u * 1024u * 1024u;
    size_t max_safe = (free_bytes > reserve) ? (free_bytes - reserve) : (free_bytes / 2u);
    max_safe &= ~(size_t)0x1FFFFFu;

    size_t target = max_safe;
    if (requested_mb > 0) {
        size_t req = ((size_t)requested_mb * 1024u * 1024u) & ~(size_t)0x1FFFFFu;
        if (req > 0 && req < max_safe) {
            target = req;
        }
    }

    while (target >= 32u * 1024u * 1024u) {
        void* p = aligned_alloc(0x200000u, target);
        if (p) {
            g_game_heap_base = (uintptr_t)p;
            g_game_heap_size = target;
            g_game_heap_used = 0;
            if (out_allocated_bytes) *out_allocated_bytes = target;
            kanso_shims_log("allocated game heap: %zu MiB at 0x%llx (free before=%zu MiB)",
                            target / (1024u * 1024u),
                            (unsigned long long)g_game_heap_base,
                            free_bytes / (1024u * 1024u));
            return true;
        }
        target -= 16u * 1024u * 1024u;
    }
    if (out_allocated_bytes) *out_allocated_bytes = 0;
    return false;
}

typedef enum {
    MOUNT_UNKNOWN = 0,
    MOUNT_ROM,
    MOUNT_SAVE,
    MOUNT_SDMC,
} MountKind;

static MountKind split_vfs_path(const char* path, const char** out_rel) {
    if (!path) {
        *out_rel = "";
        return MOUNT_UNKNOWN;
    }
    const char* colon = strchr(path, ':');
    if (!colon) {
        const char* rel = path;
        while (*rel == '/') rel++;
        *out_rel = rel;
        return MOUNT_ROM;
    }
    size_t mlen = (size_t)(colon - path);
    const char* rel = colon + 1;
    while (*rel == '/') rel++;
    *out_rel = rel;

    if (strncmp(path, g_rom_mount, mlen) == 0 && g_rom_mount[mlen] == 0) return MOUNT_ROM;
    if (strncmp(path, "rom", mlen) == 0 && mlen == 3) return MOUNT_ROM;
    if (strncmp(path, g_save_mount, mlen) == 0 && g_save_mount[mlen] == 0) return MOUNT_SAVE;
    if (strncmp(path, "save", mlen) == 0 && mlen == 4) return MOUNT_SAVE;
    if (strncmp(path, "sdmc", mlen) == 0 && mlen == 4) return MOUNT_SDMC;
    return MOUNT_UNKNOWN;
}

static uint32_t errno_to_fs_res(void) {
    if (errno == ENOENT) return RES_FS_NOT_FOUND;
    if (errno == EEXIST) return RES_FS_ALREADY_EXISTS;
    if (errno == EACCES) return RES_FS_ACCESS_DENIED;
    return RES_FS_INVALID_ARG;
}

/* ---- nn::fs shims -------------------------------------------------------- */

static uint32_t shim_fs_QueryMountRomCacheSize(size_t* out_size) {
    if (out_size) *out_size = 0x10000u;
    return RES_OK;
}

static uint32_t shim_fs_MountRom(const char* name, void* cache, size_t cache_sz) {
    (void)cache;
    (void)cache_sz;
    if (!name || !name[0]) return RES_FS_INVALID_ARG;
    snprintf(g_rom_mount, sizeof(g_rom_mount), "%s", name);

    if (!g_romfs) {
        char rom_path[600];
        snprintf(rom_path, sizeof(rom_path), "%s/romfs.bin", g_cfg.game_dir);
        g_romfs_fd = open(rom_path, O_RDONLY);
        if (g_romfs_fd >= 0) {
            char err[256] = {0};
            g_romfs = kanso_romfs_open(&g_romfs_fd, romfs_fd_read, err, sizeof(err));
            if (!g_romfs) {
                kanso_shims_log("MountRom(%s): kanso_romfs_open failed: %s", name, err);
                close(g_romfs_fd);
                g_romfs_fd = -1;
                return RES_FS_NOT_FOUND;
            }
        } else {
            kanso_shims_log("MountRom(%s): missing %s", name, rom_path);
            return RES_FS_NOT_FOUND;
        }
    }
    g_rom_mounted = true;
    kanso_shims_log("MountRom(\"%s\") OK", name);
    return RES_OK;
}

static uint32_t shim_fs_MountSaveData(const char* name, const NnUid* uid) {
    (void)uid;
    if (!name || !name[0]) return RES_FS_INVALID_ARG;
    snprintf(g_save_mount, sizeof(g_save_mount), "%s", name);
    ensure_dir_tree(g_cfg.save_dir);
    g_save_mounted = true;
    kanso_shims_log("MountSaveData(\"%s\") -> %s", name, g_cfg.save_dir);
    return RES_OK;
}

static uint32_t shim_fs_EnsureSaveData(const NnUid* uid) {
    (void)uid;
    ensure_dir_tree(g_cfg.save_dir);
    return RES_OK;
}

static void shim_fs_Unmount(const char* name) {
    if (!name) return;
    if (strcmp(name, g_rom_mount) == 0) g_rom_mounted = false;
    if (strcmp(name, g_save_mount) == 0) g_save_mounted = false;
}

static uint32_t shim_fs_Commit(const char* name) {
    (void)name;
    return RES_OK;
}

static int alloc_file_slot(void) {
    for (int i = 0; i < MAX_OPEN_FILES; i++) {
        if (!g_files[i].in_use) {
            memset(&g_files[i], 0, sizeof(g_files[i]));
            g_files[i].fd = -1;
            g_files[i].in_use = true;
            return i;
        }
    }
    return -1;
}

static FileSlot* get_file_slot(NnHandle fh) {
    if (fh.handle == 0 || fh.handle > MAX_OPEN_FILES) return NULL;
    FileSlot* s = &g_files[fh.handle - 1];
    return s->in_use ? s : NULL;
}

static uint32_t shim_fs_OpenFile(NnHandle* out, const char* path, int mode) {
    if (!out || !path) return RES_FS_INVALID_ARG;
    const char* rel = "";
    MountKind mk = split_vfs_path(path, &rel);

    int slot_idx = alloc_file_slot();
    if (slot_idx < 0) return RES_FS_ACCESS_DENIED;
    FileSlot* s = &g_files[slot_idx];

    if (mk == MOUNT_ROM) {
        if (g_cfg.mod_romfs_dir[0]) {
            char mod_p[768];
            snprintf(mod_p, sizeof(mod_p), "%s/%s", g_cfg.mod_romfs_dir, rel);
            int fd = open(mod_p, O_RDONLY);
            if (fd >= 0) {
                struct stat st;
                fstat(fd, &st);
                s->is_romfs_bin = false;
                s->fd = fd;
                s->size = (uint64_t)st.st_size;
                out->handle = (uint64_t)(slot_idx + 1);
                return RES_OK;
            }
        }
        uint64_t off = 0, sz = 0;
        if (g_romfs && kanso_romfs_lookup_file(g_romfs, rel, &off, &sz)) {
            s->is_romfs_bin = true;
            s->romfs_offset = off;
            s->size = sz;
            out->handle = (uint64_t)(slot_idx + 1);
            return RES_OK;
        }
        s->in_use = false;
        return RES_FS_NOT_FOUND;
    }

    char sd_path[768];
    if (mk == MOUNT_SAVE) {
        snprintf(sd_path, sizeof(sd_path), "%s/%s", g_cfg.save_dir, rel);
    } else if (mk == MOUNT_SDMC) {
        snprintf(sd_path, sizeof(sd_path), "sdmc:/%s", rel);
    } else {
        s->in_use = false;
        return RES_FS_NOT_FOUND;
    }

    int oflags = O_RDONLY;
    if ((mode & 3) == 2) oflags = O_RDWR;
    else if ((mode & 3) == 3) oflags = O_RDWR;
    int fd = open(sd_path, oflags);
    if (fd < 0) {
        s->in_use = false;
        return errno_to_fs_res();
    }
    struct stat st;
    fstat(fd, &st);
    s->is_romfs_bin = false;
    s->fd = fd;
    s->size = (uint64_t)st.st_size;
    out->handle = (uint64_t)(slot_idx + 1);
    return RES_OK;
}

static uint32_t read_slot_common(FileSlot* s, int64_t offset, void* buf, size_t size, size_t* out_read) {
    if (!s || offset < 0) return RES_FS_INVALID_ARG;
    uint64_t uoff = (uint64_t)offset;
    if (uoff >= s->size) {
        if (out_read) *out_read = 0;
        return RES_OK;
    }
    uint64_t avail = s->size - uoff;
    size_t want = size < avail ? size : (size_t)avail;
    mutexLock(&g_io_mtx);
    int fd = s->is_romfs_bin ? g_romfs_fd : s->fd;
    uint64_t phys_off = s->is_romfs_bin ? (s->romfs_offset + uoff) : uoff;
    ssize_t got = -1;
    if (fd >= 0 && lseek(fd, (off_t)phys_off, SEEK_SET) != (off_t)-1) {
        got = read(fd, buf, want);
    }
    mutexUnlock(&g_io_mtx);
    if (got < 0) return errno_to_fs_res();
    if (out_read) *out_read = (size_t)got;
    return RES_OK;
}

static uint32_t shim_fs_ReadFile_4(NnHandle fh, int64_t offset, void* buf, size_t size) {
    return read_slot_common(get_file_slot(fh), offset, buf, size, NULL);
}

static uint32_t shim_fs_ReadFile_5_out(size_t* out_read, NnHandle fh, int64_t offset, void* buf, size_t size) {
    return read_slot_common(get_file_slot(fh), offset, buf, size, out_read);
}

static uint32_t shim_fs_ReadFile_5_opt(NnHandle fh, int64_t offset, void* buf, size_t size, const NnReadOption* opt) {
    (void)opt;
    return read_slot_common(get_file_slot(fh), offset, buf, size, NULL);
}

static uint32_t shim_fs_ReadFile_6_opt(size_t* out_read, NnHandle fh, int64_t offset, void* buf, size_t size, const NnReadOption* opt) {
    (void)opt;
    return read_slot_common(get_file_slot(fh), offset, buf, size, out_read);
}

static uint32_t shim_fs_GetFileSize(int64_t* out_size, NnHandle fh) {
    FileSlot* s = get_file_slot(fh);
    if (!s || !out_size) return RES_FS_INVALID_ARG;
    *out_size = (int64_t)s->size;
    return RES_OK;
}

static void shim_fs_CloseFile(NnHandle fh) {
    FileSlot* s = get_file_slot(fh);
    if (!s) return;
    if (!s->is_romfs_bin && s->fd >= 0) close(s->fd);
    s->in_use = false;
    s->fd = -1;
}

static uint32_t shim_fs_CreateFile(const char* path, int64_t size) {
    const char* rel = "";
    MountKind mk = split_vfs_path(path, &rel);
    if (mk != MOUNT_SAVE) return RES_FS_ACCESS_DENIED;
    char sd_path[768];
    snprintf(sd_path, sizeof(sd_path), "%s/%s", g_cfg.save_dir, rel);
    ensure_parent_dir(sd_path);
    int fd = open(sd_path, O_CREAT | O_EXCL | O_RDWR, 0666);
    if (fd < 0) return errno_to_fs_res();
    if (size > 0) ftruncate(fd, (off_t)size);
    close(fd);
    return RES_OK;
}

static uint32_t shim_fs_WriteFile(NnHandle fh, int64_t offset, const void* buf, size_t size, const NnWriteOption* opt) {
    (void)opt;
    FileSlot* s = get_file_slot(fh);
    if (!s || s->is_romfs_bin || s->fd < 0 || offset < 0) return RES_FS_INVALID_ARG;
    mutexLock(&g_io_mtx);
    ssize_t w = -1;
    if (lseek(s->fd, (off_t)offset, SEEK_SET) != (off_t)-1) {
        w = write(s->fd, buf, size);
    }
    if (w > 0 && (uint64_t)offset + (uint64_t)w > s->size) {
        s->size = (uint64_t)offset + (uint64_t)w;
    }
    mutexUnlock(&g_io_mtx);
    return w >= 0 ? RES_OK : errno_to_fs_res();
}

static uint32_t shim_fs_FlushFile(NnHandle fh) {
    FileSlot* s = get_file_slot(fh);
    if (!s || s->is_romfs_bin || s->fd < 0) return RES_OK;
    fsync(s->fd);
    return RES_OK;
}

static uint32_t shim_fs_SetFileSize(NnHandle fh, int64_t size) {
    FileSlot* s = get_file_slot(fh);
    if (!s || s->is_romfs_bin || s->fd < 0 || size < 0) return RES_FS_INVALID_ARG;
    if (ftruncate(s->fd, (off_t)size) != 0) return errno_to_fs_res();
    s->size = (uint64_t)size;
    return RES_OK;
}

static uint32_t shim_fs_DeleteFile(const char* path) {
    const char* rel = "";
    if (split_vfs_path(path, &rel) != MOUNT_SAVE) return RES_FS_ACCESS_DENIED;
    char sd_path[768];
    snprintf(sd_path, sizeof(sd_path), "%s/%s", g_cfg.save_dir, rel);
    return unlink(sd_path) == 0 ? RES_OK : errno_to_fs_res();
}

static uint32_t shim_fs_CreateDirectory(const char* path) {
    const char* rel = "";
    if (split_vfs_path(path, &rel) != MOUNT_SAVE) return RES_FS_ACCESS_DENIED;
    char sd_path[768];
    snprintf(sd_path, sizeof(sd_path), "%s/%s", g_cfg.save_dir, rel);
    ensure_dir_tree(sd_path);
    return RES_OK;
}

static uint32_t shim_fs_GetEntryType(uint32_t* out_type, const char* path) {
    if (!out_type || !path) return RES_FS_INVALID_ARG;
    const char* rel = "";
    MountKind mk = split_vfs_path(path, &rel);
    if (mk == MOUNT_ROM) {
        if (g_cfg.mod_romfs_dir[0]) {
            char mod_p[768];
            snprintf(mod_p, sizeof(mod_p), "%s/%s", g_cfg.mod_romfs_dir, rel);
            struct stat st;
            if (stat(mod_p, &st) == 0) {
                *out_type = S_ISDIR(st.st_mode) ? 0u : 1u;
                return RES_OK;
            }
        }
        uint64_t off = 0, sz = 0;
        if (g_romfs && kanso_romfs_lookup_file(g_romfs, rel, &off, &sz)) {
            *out_type = 1u;
            return RES_OK;
        }
        if (g_romfs && kanso_romfs_is_dir(g_romfs, rel)) {
            *out_type = 0u;
            return RES_OK;
        }
        return RES_FS_NOT_FOUND;
    }

    char sd_path[768];
    if (mk == MOUNT_SAVE) {
        snprintf(sd_path, sizeof(sd_path), "%s/%s", g_cfg.save_dir, rel);
    } else if (mk == MOUNT_SDMC) {
        snprintf(sd_path, sizeof(sd_path), "sdmc:/%s", rel);
    } else {
        return RES_FS_NOT_FOUND;
    }
    struct stat st;
    if (stat(sd_path, &st) != 0) return errno_to_fs_res();
    *out_type = S_ISDIR(st.st_mode) ? 0u : 1u;
    return RES_OK;
}

static uint32_t shim_fs_OpenDirectory(NnHandle* out, const char* path, int mode) {
    (void)mode;
    if (!out || !path) return RES_FS_INVALID_ARG;
    const char* rel = "";
    if (split_vfs_path(path, &rel) != MOUNT_ROM || !g_romfs) {
        return RES_FS_NOT_FOUND;
    }
    size_t total = 0;
    if (!kanso_romfs_list_dir(g_romfs, rel, NULL, 0, &total)) {
        return RES_FS_NOT_FOUND;
    }
    int idx = -1;
    for (int i = 0; i < MAX_OPEN_DIRS; i++) {
        if (!g_dirs[i].in_use) { idx = i; break; }
    }
    if (idx < 0) return RES_FS_ACCESS_DENIED;
    CRomFsDirItem* arr = total ? (CRomFsDirItem*)calloc(total, sizeof(CRomFsDirItem)) : NULL;
    if (total && !arr) return RES_OS_OUT_OF_MEMORY;
    size_t got_total = 0;
    kanso_romfs_list_dir(g_romfs, rel, arr, total, &got_total);
    g_dirs[idx].in_use = true;
    g_dirs[idx].items = arr;
    g_dirs[idx].count = got_total;
    g_dirs[idx].cursor = 0;
    out->handle = (uint64_t)(idx + 1);
    return RES_OK;
}

static uint32_t shim_fs_ReadDirectory(int64_t* out_read, uint8_t* entries_buf, NnHandle dh, int64_t max_entries) {
    if (!out_read || dh.handle == 0 || dh.handle > MAX_OPEN_DIRS || max_entries <= 0) return RES_FS_INVALID_ARG;
    DirSlot* d = &g_dirs[dh.handle - 1];
    if (!d->in_use) return RES_FS_INVALID_ARG;
    size_t take = 0;
    while (take < (size_t)max_entries && d->cursor < d->count) {
        CRomFsDirItem* src = &d->items[d->cursor++];
        uint8_t* dst = entries_buf + take * 0x310u;
        memset(dst, 0, 0x310u);
        snprintf((char*)dst, 0x301, "%s", src->name);
        dst[0x304] = src->is_dir ? 0 : 1;
        int64_t sz = src->is_dir ? 0 : (int64_t)src->file_size;
        memcpy(dst + 0x308, &sz, sizeof(sz));
        take++;
    }
    *out_read = (int64_t)take;
    return RES_OK;
}

static uint32_t shim_fs_GetDirectoryEntryCount(int64_t* out_count, NnHandle dh) {
    if (!out_count || dh.handle == 0 || dh.handle > MAX_OPEN_DIRS) return RES_FS_INVALID_ARG;
    DirSlot* d = &g_dirs[dh.handle - 1];
    if (!d->in_use) return RES_FS_INVALID_ARG;
    *out_count = (int64_t)d->count;
    return RES_OK;
}

static void shim_fs_CloseDirectory(NnHandle dh) {
    if (dh.handle == 0 || dh.handle > MAX_OPEN_DIRS) return;
    DirSlot* d = &g_dirs[dh.handle - 1];
    if (d->in_use && d->items) free(d->items);
    d->items = NULL;
    d->in_use = false;
}

/* ---- nn::oe / nn::account / nn::aoc shims ------------------------------- */

static void shim_oe_Initialize(void) {}

static void shim_oe_FinishStartupLogo(void) {
    appletNotifyRunning(NULL);
}

static void shim_oe_GetDisplayVersion(NnDisplayVersion* out) {
    if (!out) return;
    memset(out, 0, sizeof(*out));
    snprintf(out->name, sizeof(out->name), "%s", g_cfg.display_version[0] ? g_cfg.display_version : "1.0.0");
}

static void shim_oe_RequestToRelaunchApplication(void) {
    kanso_shims_log("RequestToRelaunchApplication -> exiting to Kanso");
    exit(0);
}

static void shim_account_Initialize(void) {}

static uint32_t shim_account_GetLastOpenedUser(NnUid* out_uid) {
    if (!out_uid) return RES_FS_INVALID_ARG;
    AccountUid uid = {0};
    Result rc = accountGetPreselectedUser(&uid);
    if (R_FAILED(rc)) {
        AccountUid* stored = envGetUserIdStorage();
        if (stored) uid = *stored;
    }
    memcpy(out_uid, &uid, sizeof(*out_uid));
    return RES_OK;
}

static int shim_aoc_CountAddOnContent(void) {
    return 0;
}

/* ---- nn::os memory heap shims ------------------------------------------- */

static uint32_t shim_os_SetMemoryHeapSize(size_t size) {
    kanso_shims_log("nn::os::SetMemoryHeapSize(%zu MiB) -> backed by %zu MiB pool",
                    size / (1024u * 1024u), g_game_heap_size / (1024u * 1024u));
    return (g_game_heap_base != 0) ? RES_OK : RES_OS_OUT_OF_MEMORY;
}

static uint32_t shim_os_AllocateMemoryBlock(uintptr_t* out_addr, size_t size) {
    if (!out_addr || size == 0 || g_game_heap_base == 0) return RES_OS_OUT_OF_MEMORY;
    size_t aligned = (size + 0x1FFFFFu) & ~(size_t)0x1FFFFFu;
    if (g_game_heap_used + aligned > g_game_heap_size) {
        return RES_OS_OUT_OF_MEMORY;
    }
    uintptr_t ptr = g_game_heap_base + g_game_heap_used;
    g_game_heap_used += aligned;
    for (int i = 0; i < MAX_HEAP_BLOCKS; i++) {
        if (!g_heap_blocks[i].in_use) {
            g_heap_blocks[i].in_use = true;
            g_heap_blocks[i].addr = ptr;
            g_heap_blocks[i].size = aligned;
            break;
        }
    }
    *out_addr = ptr;
    return RES_OK;
}

static void shim_os_FreeMemoryBlock(uintptr_t addr, size_t size) {
    (void)size;
    for (int i = 0; i < MAX_HEAP_BLOCKS; i++) {
        if (g_heap_blocks[i].in_use && g_heap_blocks[i].addr == addr) {
            g_heap_blocks[i].in_use = false;
        }
    }
}

/* ---- nn::ro dynamic module shims ---------------------------------------- */

typedef struct {
    u64 nro_base;
    void* nro_buf;
    void* bss_buf;
} KansoRoHandle;

static void shim_ro_Initialize(void) {}
static uint32_t shim_ro_LoadNrr(void* info, const void* nrr, size_t sz) {
    (void)info; (void)nrr; (void)sz;
    return RES_OK;
}
static void shim_ro_UnloadNrr(void* info) { (void)info; }

static uint32_t shim_ro_LoadModule(void** out_mod_struct, const void* nro_img, void* bss, size_t bss_sz, int bind_flag) {
    (void)bind_flag;
    if (!out_mod_struct || !nro_img || !g_linker) return RES_FS_INVALID_ARG;
    const NroHeader* hdr = (const NroHeader*)((const uint8_t*)nro_img + 0x10);
    if (hdr->magic != NROHEADER_MAGIC || hdr->size < 0x100) return RES_FS_INVALID_ARG;

    void* nro_copy = aligned_alloc(0x1000u, hdr->size);
    void* bss_alloc = aligned_alloc(0x1000u, bss_sz > 0 ? bss_sz : 0x1000u);
    if (!nro_copy || !bss_alloc) {
        free(nro_copy);
        free(bss_alloc);
        return RES_OS_OUT_OF_MEMORY;
    }
    memcpy(nro_copy, nro_img, hdr->size);
    memset(bss_alloc, 0, bss_sz > 0 ? bss_sz : 0x1000u);
    armDCacheFlush(nro_copy, hdr->size);

    u64 base = 0;
    Result rc = ldrRoLoadNro(&base, (u64)(uintptr_t)nro_copy, hdr->size, (u64)(uintptr_t)bss_alloc, bss_sz);
    if (R_FAILED(rc)) {
        free(nro_copy);
        free(bss_alloc);
        kanso_shims_log("nn::ro::LoadModule ldrRoLoadNro failed rc=0x%x", (unsigned)rc);
        return (uint32_t)rc;
    }
    (void)bss;
    char err[128] = {0};
    if (kanso_linker_add_module(g_linker, "ro_mod", (uintptr_t)base, hdr->size + bss_sz, err, sizeof(err))) {
        CLinkReport rep = {0};
        kanso_linker_link_all(g_linker, &rep, NULL, 0);
        armDCacheFlush((void*)(uintptr_t)base, hdr->size + bss_sz);
        armICacheInvalidate((void*)(uintptr_t)base, hdr->size + bss_sz);
    }
    KansoRoHandle* h = (KansoRoHandle*)calloc(1, sizeof(KansoRoHandle));
    if (h) {
        h->nro_base = base;
        h->nro_buf = nro_copy;
        h->bss_buf = bss_alloc;
    }
    out_mod_struct[0] = h;
    return RES_OK;
}

static void shim_ro_UnloadModule(void** mod_struct) {
    if (!mod_struct || !mod_struct[0]) return;
    KansoRoHandle* h = (KansoRoHandle*)mod_struct[0];
    ldrRoUnloadNro(h->nro_base);
    free(h->nro_buf);
    free(h->bss_buf);
    free(h);
    mod_struct[0] = NULL;
}

static uint32_t shim_ro_LookupSymbol(uintptr_t* out_addr, const char* name) {
    if (!out_addr || !name || !g_linker) return RES_FS_INVALID_ARG;
    uintptr_t a = kanso_linker_lookup(g_linker, name);
    if (!a) return RES_FS_NOT_FOUND;
    *out_addr = a;
    return RES_OK;
}

/* ---- Shim Override Table registration ---------------------------------- */

void kanso_shims_register_all(KansoLinker* linker) {
    if (!linker) return;

#define REG(sym, fn) kanso_linker_register_shim(linker, (sym), (uintptr_t)(fn))
    /* nn::fs */
    REG("_ZN2nn2fs23QueryMountRomCacheSizeEPm", shim_fs_QueryMountRomCacheSize);
    REG("_ZN2nn2fs8MountRomEPKcPvm", shim_fs_MountRom);
    REG("_ZN2nn2fs13MountSaveDataEPKcRKNS_7account3UidE", shim_fs_MountSaveData);
    REG("_ZN2nn2fs21MountSaveDataReadOnlyEPKcRKNS_7account3UidE", shim_fs_MountSaveData);
    REG("_ZN2nn2fs14EnsureSaveDataERKNS_7account3UidE", shim_fs_EnsureSaveData);
    REG("_ZN2nn2fs7UnmountEPKc", shim_fs_Unmount);
    REG("_ZN2nn2fs6CommitEPKc", shim_fs_Commit);
    REG("_ZN2nn2fs8OpenFileEPNS0_10FileHandleEPKci", shim_fs_OpenFile);
    REG("_ZN2nn2fs8ReadFileENS0_10FileHandleElPvm", shim_fs_ReadFile_4);
    REG("_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvm", shim_fs_ReadFile_5_out);
    REG("_ZN2nn2fs8ReadFileENS0_10FileHandleElPvmRKNS0_10ReadOptionE", shim_fs_ReadFile_5_opt);
    REG("_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvmRKNS0_10ReadOptionE", shim_fs_ReadFile_6_opt);
    REG("_ZN2nn2fs11GetFileSizeEPlNS0_10FileHandleE", shim_fs_GetFileSize);
    REG("_ZN2nn2fs9CloseFileENS0_10FileHandleE", shim_fs_CloseFile);
    REG("_ZN2nn2fs10CreateFileEPKcl", shim_fs_CreateFile);
    REG("_ZN2nn2fs9WriteFileENS0_10FileHandleElPKvmRKNS0_11WriteOptionE", shim_fs_WriteFile);
    REG("_ZN2nn2fs9FlushFileENS0_10FileHandleE", shim_fs_FlushFile);
    REG("_ZN2nn2fs11SetFileSizeENS0_10FileHandleEl", shim_fs_SetFileSize);
    REG("_ZN2nn2fs10DeleteFileEPKc", shim_fs_DeleteFile);
    REG("_ZN2nn2fs15CreateDirectoryEPKc", shim_fs_CreateDirectory);
    REG("_ZN2nn2fs12GetEntryTypeEPNS0_18DirectoryEntryTypeEPKc", shim_fs_GetEntryType);
    REG("_ZN2nn2fs13OpenDirectoryEPNS0_15DirectoryHandleEPKci", shim_fs_OpenDirectory);
    REG("_ZN2nn2fs13ReadDirectoryEPlPNS0_14DirectoryEntryENS0_15DirectoryHandleEl", shim_fs_ReadDirectory);
    REG("_ZN2nn2fs22GetDirectoryEntryCountEPlNS0_15DirectoryHandleE", shim_fs_GetDirectoryEntryCount);
    REG("_ZN2nn2fs14CloseDirectoryENS0_15DirectoryHandleE", shim_fs_CloseDirectory);
    /* nn::oe */
    REG("_ZN2nn2oe10InitializeEv", shim_oe_Initialize);
    REG("_ZN2nn2oe17FinishStartupLogoEv", shim_oe_FinishStartupLogo);
    REG("_ZN2nn2oe17GetDisplayVersionEPNS0_14DisplayVersionE", shim_oe_GetDisplayVersion);
    REG("_ZN2nn2oe28RequestToRelaunchApplicationEv", shim_oe_RequestToRelaunchApplication);
    /* nn::account */
    REG("_ZN2nn7account10InitializeEv", shim_account_Initialize);
    REG("_ZN2nn7account17GetLastOpenedUserEPNS0_3UidE", shim_account_GetLastOpenedUser);
    /* nn::aoc */
    REG("_ZN2nn3aoc17CountAddOnContentEv", shim_aoc_CountAddOnContent);
    /* nn::os */
    REG("_ZN2nn2os17SetMemoryHeapSizeEm", shim_os_SetMemoryHeapSize);
    REG("_ZN2nn2os19AllocateMemoryBlockEPmm", shim_os_AllocateMemoryBlock);
    REG("_ZN2nn2os15FreeMemoryBlockEmm", shim_os_FreeMemoryBlock);
    /* nn::ro */
    REG("_ZN2nn2ro10InitializeEv", shim_ro_Initialize);
    REG("_ZN2nn2ro7LoadNrrEPNS0_16RegistrationInfoEPKv", shim_ro_LoadNrr);
    REG("_ZN2nn2ro9UnloadNrrEPNS0_16RegistrationInfoE", shim_ro_UnloadNrr);
    REG("_ZN2nn2ro10LoadModuleEPNS0_6ModuleEPKvPvmNS0_8BindFlagE", shim_ro_LoadModule);
    REG("_ZN2nn2ro12UnloadModuleEPNS0_6ModuleE", shim_ro_UnloadModule);
    REG("_ZN2nn2ro12LookupSymbolEPmPKc", shim_ro_LookupSymbol);
#undef REG
}
