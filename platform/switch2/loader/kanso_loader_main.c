#include "kanso_loader_ffi.h"
#include "nnsdk_shims.h"

#include <dirent.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>

#include <switch.h>

#define MAX_LOADED_MODS 16

typedef struct {
    char name[32];
    u64 nro_base;
    void* nro_buf;
    void* bss_buf;
    size_t map_span;
} LoadedMod;

static LoadedMod g_mods[MAX_LOADED_MODS];
static size_t g_mod_count = 0;

static void to_sd_path(const char* src, char* dst, size_t cap) {
    if (!src || !src[0]) {
        snprintf(dst, cap, "sdmc:/");
    } else if (strncmp(src, "sdmc:/", 6) == 0) {
        snprintf(dst, cap, "%s", src);
    } else if (src[0] == '/') {
        snprintf(dst, cap, "sdmc:%s", src);
    } else {
        snprintf(dst, cap, "sdmc:/%s", src);
    }
}

static uint8_t* read_entire_file(const char* path, size_t* out_len) {
    FILE* f = fopen(path, "rb");
    if (!f) return NULL;
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (sz <= 0) {
        fclose(f);
        return NULL;
    }
    uint8_t* buf = (uint8_t*)malloc((size_t)sz);
    if (!buf) {
        fclose(f);
        return NULL;
    }
    size_t got = fread(buf, 1, (size_t)sz, f);
    fclose(f);
    if (got != (size_t)sz) {
        free(buf);
        return NULL;
    }
    *out_len = got;
    return buf;
}

static void show_fatal_error(const char* title, const char* detail) {
    kanso_shims_log("FATAL: %s — %s", title, detail);
    consoleInit(NULL);
    printf("\n  Kanso Game Loader Error\n");
    printf("  =======================\n\n");
    printf("  %s\n", title);
    printf("  %s\n\n", detail);
    printf("  Log: /kanso/loader.log\n");
    printf("  Press B or + to return to Kanso.\n");
    consoleUpdate(NULL);

    padConfigureInput(1, HidNpadStyleSet_NpadStandard);
    PadState pad;
    padInitializeDefault(&pad);
    while (appletMainLoop()) {
        padUpdate(&pad);
        u64 down = padGetButtonsDown(&pad);
        if (down & (HidNpadButton_B | HidNpadButton_Plus)) break;
        consoleUpdate(NULL);
    }
    consoleExit(NULL);
}

static size_t collect_patches_for_nso(
    const char* patch_dir,
    const uint8_t* build_id,
    const uint8_t** out_ptrs,
    size_t* out_lens,
    uint8_t** owned_bufs,
    size_t cap
) {
    if (!patch_dir[0]) return 0;
    DIR* d = opendir(patch_dir);
    if (!d) return 0;
    size_t count = 0;
    struct dirent* ent;
    while (count < cap && (ent = readdir(d)) != NULL) {
        if (ent->d_name[0] == '.') continue;
        if (!kanso_loader_ips_matches_build_id(ent->d_name, build_id)) continue;
        char full[768];
        snprintf(full, sizeof(full), "%s/%s", patch_dir, ent->d_name);
        size_t len = 0;
        uint8_t* raw = read_entire_file(full, &len);
        if (raw) {
            owned_bufs[count] = raw;
            out_ptrs[count] = raw;
            out_lens[count] = len;
            count++;
        }
    }
    closedir(d);
    return count;
}

static bool load_single_nso(
    KansoLinker* linker,
    const char* mod_name,
    const char* nso_path,
    const char* patch_dir,
    char* err_buf,
    size_t err_cap
) {
    if (g_mod_count >= MAX_LOADED_MODS) {
        snprintf(err_buf, err_cap, "Too many NSO modules (> %d)", MAX_LOADED_MODS);
        return false;
    }

    size_t nso_len = 0;
    uint8_t* nso_raw = read_entire_file(nso_path, &nso_len);
    if (!nso_raw) {
        snprintf(err_buf, err_cap, "Failed reading %s", nso_path);
        return false;
    }

    uint8_t build_id[32] = {0};
    kanso_loader_read_nso_build_id(nso_raw, nso_len, build_id);

    const uint8_t* patch_ptrs[16] = {0};
    size_t patch_lens[16] = {0};
    uint8_t* patch_bufs[16] = {0};
    size_t patch_count = collect_patches_for_nso(patch_dir, build_id, patch_ptrs, patch_lens, patch_bufs, 16);

    CNro0Result nro = {0};
    bool ok = kanso_loader_nso_to_nro0(
        nso_raw, nso_len, patch_ptrs, patch_lens, patch_count, &nro, err_buf, err_cap
    );
    free(nso_raw);
    for (size_t i = 0; i < patch_count; i++) free(patch_bufs[i]);
    if (!ok) return false;

    void* nro_buf = aligned_alloc(0x1000u, nro.len);
    size_t bss_alloc = nro.bss_size > 0 ? nro.bss_size : 0x1000u;
    void* bss_buf = aligned_alloc(0x1000u, bss_alloc);
    if (!nro_buf || !bss_buf) {
        free(nro_buf);
        free(bss_buf);
        kanso_loader_free_buf(nro.ptr, nro.len);
        snprintf(err_buf, err_cap, "Out of memory mapping %s (%zu bytes)", mod_name, nro.len + bss_alloc);
        return false;
    }
    memcpy(nro_buf, nro.ptr, nro.len);
    memset(bss_buf, 0, bss_alloc);
    armDCacheFlush(nro_buf, nro.len);

    u64 nro_base = 0;
    Result rc = ldrRoLoadNro(&nro_base, (u64)(uintptr_t)nro_buf, nro.len, (u64)(uintptr_t)bss_buf, nro.bss_size);
    if (R_FAILED(rc)) {
        free(nro_buf);
        free(bss_buf);
        kanso_loader_free_buf(nro.ptr, nro.len);
        snprintf(err_buf, err_cap, "ldrRoLoadNro(%s) failed: rc=0x%x (mod=%u desc=%u)",
                 mod_name, (unsigned)rc, R_MODULE(rc), R_DESCRIPTION(rc));
        return false;
    }

    size_t map_span = (nro.len - 0x1000u) + nro.bss_size;
    uintptr_t game_base = (uintptr_t)(nro_base + 0x1000u);
    ok = kanso_linker_add_module(linker, mod_name, game_base, map_span, err_buf, err_cap);
    kanso_loader_free_buf(nro.ptr, nro.len);

    if (!ok) {
        ldrRoUnloadNro(nro_base);
        free(nro_buf);
        free(bss_buf);
        return false;
    }

    LoadedMod* lm = &g_mods[g_mod_count++];
    snprintf(lm->name, sizeof(lm->name), "%s", mod_name);
    lm->nro_base = nro_base;
    lm->nro_buf = nro_buf;
    lm->bss_buf = bss_buf;
    lm->map_span = map_span;

    kanso_shims_log("mapped %s: nro_base=0x%llx game_base=0x%llx size=0x%zx bss=0x%zx ro=0x%zx data=0x%zx patches=%zu",
                    mod_name,
                    (unsigned long long)nro_base,
                    (unsigned long long)game_base,
                    nro.len,
                    nro.bss_size,
                    nro.ro_start,
                    nro.data_start,
                    patch_count);
    return true;
}

static void unload_all_mods(void) {
    for (size_t i = 0; i < g_mod_count; i++) {
        ldrRoUnloadNro(g_mods[i].nro_base);
        free(g_mods[i].nro_buf);
        free(g_mods[i].bss_buf);
    }
    g_mod_count = 0;
}

int main(int argc, char** argv) {
    KansoGameRuntimeConfig cfg;
    memset(&cfg, 0, sizeof(cfg));
    snprintf(cfg.menu_path, sizeof(cfg.menu_path), "sdmc:/switch/kanso/kanso.nro");
    snprintf(cfg.display_version, sizeof(cfg.display_version), "1.0.0");
    cfg.log_enabled = true;

    for (int i = 1; i < argc; i++) {
        if (strncmp(argv[i], "menu=", 5) == 0) {
            to_sd_path(argv[i] + 5, cfg.menu_path, sizeof(cfg.menu_path));
        } else if (!cfg.game_dir[0]) {
            to_sd_path(argv[i], cfg.game_dir, sizeof(cfg.game_dir));
        }
    }

    if (envHasNextLoad()) {
        char menu_argv[600];
        snprintf(menu_argv, sizeof(menu_argv), "\"%s\"", cfg.menu_path);
        envSetNextLoad(cfg.menu_path, menu_argv);
    }

    if (!cfg.game_dir[0]) {
        kanso_shims_init(&cfg, NULL);
        show_fatal_error("Missing game folder argument", "Launch a game from Kanso using Direct (No Donor) mode.");
        kanso_shims_shutdown();
        return 1;
    }

    /* Inspect main.npdm and control.nacp for TitleID + version */
    char npdm_path[600];
    snprintf(npdm_path, sizeof(npdm_path), "%s/exefs/main.npdm", cfg.game_dir);
    size_t npdm_len = 0;
    uint8_t* npdm_raw = read_entire_file(npdm_path, &npdm_len);
    if (npdm_raw) {
        uint32_t sys_res = 0, stack = 0;
        kanso_loader_parse_npdm(npdm_raw, npdm_len, &cfg.title_id, &sys_res, &stack);
        free(npdm_raw);
    }

    char nacp_path[600];
    snprintf(nacp_path, sizeof(nacp_path), "%s/control.nacp", cfg.game_dir);
    size_t nacp_len = 0;
    uint8_t* nacp_raw = read_entire_file(nacp_path, &nacp_len);
    if (nacp_raw) {
        kanso_loader_parse_nacp_version(nacp_raw, nacp_len, cfg.display_version, sizeof(cfg.display_version));
        free(nacp_raw);
    }

    char patch_dir[600] = {0};
    char mod_exefs_dir[600] = {0};
    if (cfg.title_id != 0) {
        char tid_hex[24];
        snprintf(tid_hex, sizeof(tid_hex), "%016llx", (unsigned long long)(cfg.title_id & ~0xFFFULL));
        snprintf(cfg.mod_romfs_dir, sizeof(cfg.mod_romfs_dir), "sdmc:/kanso/%s/mods/romfs", tid_hex);
        snprintf(cfg.save_dir, sizeof(cfg.save_dir), "sdmc:/kanso/saves/%s", tid_hex);
        snprintf(patch_dir, sizeof(patch_dir), "sdmc:/kanso/%s/exefs_patches", tid_hex);
        snprintf(mod_exefs_dir, sizeof(mod_exefs_dir), "sdmc:/kanso/%s/exefs", tid_hex);

        char cfg_path[600];
        snprintf(cfg_path, sizeof(cfg_path), "sdmc:/kanso/%s/game.cfg", tid_hex);
        size_t cfg_len = 0;
        uint8_t* cfg_raw = read_entire_file(cfg_path, &cfg_len);
        if (cfg_raw) {
            kanso_loader_parse_cfg(cfg_raw, cfg_len, &cfg.requested_memory_mb, &cfg.log_enabled);
            free(cfg_raw);
        }
    } else {
        snprintf(cfg.save_dir, sizeof(cfg.save_dir), "sdmc:/kanso/saves/default");
    }

    KansoLinker* linker = kanso_linker_new();
    kanso_shims_init(&cfg, linker);
    kanso_shims_register_all(linker);

    Result rc = ldrRoInitialize();
    if (R_FAILED(rc)) {
        char msg[128];
        snprintf(msg, sizeof(msg), "ldrRoInitialize failed: rc=0x%x (requires kaiHEN)", (unsigned)rc);
        show_fatal_error("Cannot initialize ldr:ro", msg);
        kanso_linker_free(linker);
        kanso_shims_shutdown();
        return 1;
    }

    char err[256] = {0};
    static const char* const k_mod_order[] = {
        "main", "subsdk0", "subsdk1", "subsdk2", "subsdk3", "subsdk4",
        "subsdk5", "subsdk6", "subsdk7", "subsdk8", "subsdk9", "sdk"
    };
    for (size_t i = 0; i < sizeof(k_mod_order) / sizeof(k_mod_order[0]); i++) {
        const char* mname = k_mod_order[i];
        char cand[768] = {0};
        struct stat st;
        if (mod_exefs_dir[0]) {
            snprintf(cand, sizeof(cand), "%s/%s", mod_exefs_dir, mname);
            if (stat(cand, &st) == 0 && !S_ISDIR(st.st_mode)) {
                if (!load_single_nso(linker, mname, cand, patch_dir, err, sizeof(err))) {
                    show_fatal_error("Module load failed (mod override)", err);
                    unload_all_mods();
                    ldrRoExit();
                    kanso_linker_free(linker);
                    kanso_shims_shutdown();
                    return 1;
                }
                continue;
            }
        }
        snprintf(cand, sizeof(cand), "%s/exefs/%s", cfg.game_dir, mname);
        if (stat(cand, &st) == 0 && !S_ISDIR(st.st_mode)) {
            if (!load_single_nso(linker, mname, cand, patch_dir, err, sizeof(err))) {
                show_fatal_error("Module load failed", err);
                unload_all_mods();
                ldrRoExit();
                kanso_linker_free(linker);
                kanso_shims_shutdown();
                return 1;
            }
        }
    }

    if (g_mod_count == 0) {
        show_fatal_error("No NSO modules loaded", "Game folder is missing exefs/main.");
        ldrRoExit();
        kanso_linker_free(linker);
        kanso_shims_shutdown();
        return 1;
    }

    CLinkReport report = {0};
    char unresolved[512] = {0};
    kanso_linker_link_all(linker, &report, unresolved, sizeof(unresolved));
    kanso_shims_log("linked %zu modules: relocs=%zu shims=%zu tls=%zu unresolved=%zu sample=[%s]",
                    report.modules_linked,
                    report.relocs_applied,
                    report.shims_bound,
                    report.tls_relocs,
                    report.unresolved_count,
                    unresolved);

    for (size_t i = 0; i < g_mod_count; i++) {
        armDCacheFlush((void*)(uintptr_t)g_mods[i].nro_base, 0x1000u + g_mods[i].map_span);
        armICacheInvalidate((void*)(uintptr_t)g_mods[i].nro_base, 0x1000u + g_mods[i].map_span);
    }

    size_t heap_bytes = 0;
    kanso_shims_init_game_heap(cfg.requested_memory_mb, &heap_bytes);

    uintptr_t nn_main = kanso_linker_lookup(linker, "nnMain");
    if (!nn_main) {
        show_fatal_error("Entry point nnMain not found", "Ensure exefs/main and exefs/sdk are unpacked cleanly.");
        unload_all_mods();
        ldrRoExit();
        kanso_linker_free(linker);
        kanso_shims_shutdown();
        return 1;
    }

    uintptr_t nn_startup = kanso_linker_lookup(linker, "nninitStartup");
    size_t init_count = kanso_linker_run_init_arrays(linker);
    kanso_shims_log("ran %zu init_array constructors; nninitStartup=0x%llx nnMain=0x%llx",
                    init_count, (unsigned long long)nn_startup, (unsigned long long)nn_main);

    if (nn_startup) {
        typedef void (*StartupFn)(void);
        ((StartupFn)nn_startup)();
    }

    typedef void (*NnMainFn)(void);
    ((NnMainFn)nn_main)();

    unload_all_mods();
    ldrRoExit();
    kanso_linker_free(linker);
    kanso_shims_shutdown();
    return 0;
}
