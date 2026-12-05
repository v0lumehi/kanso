#ifndef KANSO_UNPACK_H
#define KANSO_UNPACK_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum {
    KANSO_UNPACK_IDLE = 0,
    KANSO_UNPACK_RUNNING = 1,
    KANSO_UNPACK_DONE = 2,
    KANSO_UNPACK_FAILED = 3,
    KANSO_UNPACK_CANCELLED = 4
} KansoUnpackState;

typedef struct {
    int32_t state;
    uint64_t bytes_done;
    uint64_t bytes_total;
    char phase[64];
    char error[256];
    char out_dir[512];
} KansoUnpackProgress;

/**
 * Unpacks an encrypted .nsp / .nsz (and optional Update .nsp / .nsz via BKTR)
 * into `out_dir/{exefs/,romfs.bin,control.nacp,info.txt}`.
 *
 * Returns one of KansoUnpackState (DONE, FAILED, CANCELLED).
 */
int kanso_unpack_run(
    const char* base_path,
    const char* update_path,
    const char* out_dir,
    const char* keys_override,
    const char* sd_prefix,
    KansoUnpackProgress* prog,
    volatile int* cancel_flag
);

#ifdef KANSO_UNPACK_TEST
void kanso_test_aes128_encrypt_block(const uint8_t key[16], uint8_t block[16]);
void kanso_test_aes128_decrypt_block(const uint8_t key[16], uint8_t block[16]);
void kanso_test_aes128_ctr(const uint8_t key[16], const uint8_t upper[8], uint64_t offset, uint8_t* data, uint64_t len);
void kanso_test_xts_decrypt(const uint8_t hk[32], uint8_t* data, uint64_t len, uint64_t sector_size, uint64_t first_sector);
#endif

#ifdef __cplusplus
}
#endif

#endif
