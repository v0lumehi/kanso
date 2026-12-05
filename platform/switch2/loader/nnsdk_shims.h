#ifndef KANSO_NNSDK_SHIMS_H
#define KANSO_NNSDK_SHIMS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "kanso_loader_ffi.h"

typedef struct {
    char game_dir[512];
    char mod_romfs_dir[512];
    char save_dir[512];
    char menu_path[512];
    char display_version[16];
    uint64_t title_id;
    uint32_t requested_memory_mb;
    bool log_enabled;
} KansoGameRuntimeConfig;

void kanso_shims_init(const KansoGameRuntimeConfig* cfg, KansoLinker* linker);
void kanso_shims_shutdown(void);
void kanso_shims_log(const char* fmt, ...);
void kanso_shims_register_all(KansoLinker* linker);
bool kanso_shims_init_game_heap(uint32_t requested_mb, size_t* out_allocated_bytes);

#endif
