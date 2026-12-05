#ifndef KANSO_LOADER_FFI_H
#define KANSO_LOADER_FFI_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct {
    uint8_t* ptr;
    size_t len;
    size_t bss_size;
    uint8_t build_id[32];
    size_t ro_start;
    size_t data_start;
    size_t mod0_offset;
} CNro0Result;

typedef struct {
    size_t modules_linked;
    size_t relocs_applied;
    size_t shims_bound;
    size_t tls_relocs;
    size_t unresolved_count;
} CLinkReport;

typedef struct {
    char name[256];
    bool is_dir;
    uint64_t file_size;
} CRomFsDirItem;

typedef struct Linker KansoLinker;
typedef struct RomFsIndex KansoRomFsIndex;
typedef intptr_t (*CRomFsReadFn)(void* ctx, uint64_t offset, uint8_t* buf, size_t len);

bool kanso_loader_nso_to_nro0(
    const uint8_t* nso_ptr,
    size_t nso_len,
    const uint8_t* const* patch_ptrs,
    const size_t* patch_lens,
    size_t patch_count,
    CNro0Result* out,
    char* err_buf,
    size_t err_cap
);

void kanso_loader_free_buf(uint8_t* ptr, size_t len);
bool kanso_loader_read_nso_build_id(const uint8_t* hdr_ptr, size_t hdr_len, uint8_t* out_id);
bool kanso_loader_ips_matches_build_id(const char* filename, const uint8_t* build_id);

KansoLinker* kanso_linker_new(void);
void kanso_linker_free(KansoLinker* linker);
bool kanso_linker_add_module(
    KansoLinker* linker,
    const char* name,
    uintptr_t game_base,
    size_t mem_span,
    char* err_buf,
    size_t err_cap
);
void kanso_linker_register_shim(KansoLinker* linker, const char* symbol, uintptr_t addr);
void kanso_linker_link_all(
    KansoLinker* linker,
    CLinkReport* out_report,
    char* unresolved_buf,
    size_t unresolved_cap
);
uintptr_t kanso_linker_lookup(const KansoLinker* linker, const char* symbol);
uintptr_t kanso_linker_lookup_module_symbol(const KansoLinker* linker, const char* symbol);
size_t kanso_linker_run_init_arrays(const KansoLinker* linker);

KansoRomFsIndex* kanso_romfs_open(
    void* ctx,
    CRomFsReadFn read_fn,
    char* err_buf,
    size_t err_cap
);
void kanso_romfs_close(KansoRomFsIndex* idx);
bool kanso_romfs_lookup_file(
    const KansoRomFsIndex* idx,
    const char* path,
    uint64_t* out_offset,
    uint64_t* out_size
);
bool kanso_romfs_is_dir(const KansoRomFsIndex* idx, const char* path);
bool kanso_romfs_list_dir(
    const KansoRomFsIndex* idx,
    const char* path,
    CRomFsDirItem* out_items,
    size_t max_items,
    size_t* out_total
);

bool kanso_loader_parse_npdm(
    const uint8_t* npdm_ptr,
    size_t npdm_len,
    uint64_t* out_title_id,
    uint32_t* out_sys_res,
    uint32_t* out_stack
);
void kanso_loader_parse_cfg(
    const uint8_t* cfg_ptr,
    size_t cfg_len,
    uint32_t* out_memory_mb,
    bool* out_log_enabled
);
bool kanso_loader_parse_nacp_version(
    const uint8_t* nacp_ptr,
    size_t nacp_len,
    char* out_ver,
    size_t out_cap
);

#ifdef __cplusplus
}
#endif

#endif
