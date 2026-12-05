#define _POSIX_C_SOURCE 200809L
#define _FILE_OFFSET_BITS 64

#include "kanso_unpack.h"

#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
#include <zstd.h>

#if defined(__ARM_FEATURE_CRYPTO)
#include <arm_neon.h>
#endif

/* ---------- Helpers ---------- */

static void zero_volatile(void* p, size_t n) {
    volatile uint8_t* vp = (volatile uint8_t*)p;
    while (n--) *vp++ = 0;
}

static uint32_t u32le(const uint8_t* b, size_t o) {
    return (uint32_t)b[o] | ((uint32_t)b[o + 1] << 8) | ((uint32_t)b[o + 2] << 16) |
           ((uint32_t)b[o + 3] << 24);
}

static uint64_t u64le(const uint8_t* b, size_t o) {
    return (uint64_t)u32le(b, o) | ((uint64_t)u32le(b, o + 4) << 32);
}

static void u64be_write(uint8_t out[8], uint64_t v) {
    for (int i = 0; i < 8; i++) out[i] = (uint8_t)(v >> (56 - i * 8));
}

static void u32be_write(uint8_t out[4], uint32_t v) {
    out[0] = (uint8_t)(v >> 24);
    out[1] = (uint8_t)(v >> 16);
    out[2] = (uint8_t)(v >> 8);
    out[3] = (uint8_t)v;
}

static int ci_eq(const char* a, const char* b) {
    while (*a && *b) {
        if (tolower((unsigned char)*a) != tolower((unsigned char)*b)) return 0;
        a++;
        b++;
    }
    return *a == *b;
}

static int ends_with_ci(const char* s, const char* suf) {
    size_t sl = strlen(s), sufl = strlen(suf);
    if (sl < sufl) return 0;
    return ci_eq(s + sl - sufl, suf);
}

static void make_sd_path(const char* sd_prefix, const char* in, char* out, size_t cap) {
    if (!in || !out || cap == 0) return;
    if (!sd_prefix || !sd_prefix[0] || strncmp(in, sd_prefix, strlen(sd_prefix)) == 0) {
        snprintf(out, cap, "%s", in);
    } else if (in[0] == '/') {
        snprintf(out, cap, "%s%s", sd_prefix, in);
    } else {
        snprintf(out, cap, "%s/%s", sd_prefix, in);
    }
}

static bool mkdir_p(const char* path) {
    char tmp[1024];
    snprintf(tmp, sizeof(tmp), "%s", path);
    size_t len = strlen(tmp);
    if (len == 0) return false;
    while (len > 1 && tmp[len - 1] == '/') tmp[--len] = '\0';

    char* start = tmp;
    char* colon = strstr(tmp, ":/");
    if (colon) start = colon + 2;
    else if (tmp[0] == '/') start = tmp + 1;

    for (char* p = start; *p; p++) {
        if (*p == '/') {
            *p = '\0';
            if (mkdir(tmp, 0777) != 0 && errno != EEXIST) {
                struct stat st;
                if (stat(tmp, &st) != 0 || !S_ISDIR(st.st_mode)) return false;
            }
            *p = '/';
        }
    }
    if (mkdir(tmp, 0777) != 0 && errno != EEXIST) {
        struct stat st;
        if (stat(tmp, &st) != 0 || !S_ISDIR(st.st_mode)) return false;
    }
    return true;
}

static void rm_rf(const char* path) {
    DIR* d = opendir(path);
    if (!d) {
        unlink(path);
        return;
    }
    struct dirent* ent;
    while ((ent = readdir(d)) != NULL) {
        if (strcmp(ent->d_name, ".") == 0 || strcmp(ent->d_name, "..") == 0) continue;
        char child[1280];
        snprintf(child, sizeof(child), "%s/%s", path, ent->d_name);
        struct stat st;
        if (stat(child, &st) == 0 && S_ISDIR(st.st_mode)) {
            rm_rf(child);
        } else {
            unlink(child);
        }
    }
    closedir(d);
    rmdir(path);
}

static void set_prog_phase(KansoUnpackProgress* prog, const char* fmt, ...) {
    if (!prog) return;
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(prog->phase, sizeof(prog->phase), fmt, ap);
    va_end(ap);
}

static void set_prog_error(KansoUnpackProgress* prog, const char* fmt, ...) {
    if (!prog) return;
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(prog->error, sizeof(prog->error), fmt, ap);
    va_end(ap);
}

/* ---------- FIPS-197 AES-128 + Nintendo CTR / XTS ---------- */

static const uint8_t AES_SBOX[256] = {
    0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
    0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
    0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
    0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
    0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
    0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
    0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
    0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
    0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
    0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
    0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
    0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
    0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
    0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
    0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
    0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16
};

static const uint8_t AES_INV_SBOX[256] = {
    0x52,0x09,0x6a,0xd5,0x30,0x36,0xa5,0x38,0xbf,0x40,0xa3,0x9e,0x81,0xf3,0xd7,0xfb,
    0x7c,0xe3,0x39,0x82,0x9b,0x2f,0xff,0x87,0x34,0x8e,0x43,0x44,0xc4,0xde,0xe9,0xcb,
    0x54,0x7b,0x94,0x32,0xa6,0xc2,0x23,0x3d,0xee,0x4c,0x95,0x0b,0x42,0xfa,0xc3,0x4e,
    0x08,0x2e,0xa1,0x66,0x28,0xd9,0x24,0xb2,0x76,0x5b,0xa2,0x49,0x6d,0x8b,0xd1,0x25,
    0x72,0xf8,0xf6,0x64,0x86,0x68,0x98,0x16,0xd4,0xa4,0x5c,0xcc,0x5d,0x65,0xb6,0x92,
    0x6c,0x70,0x48,0x50,0xfd,0xed,0xb9,0xda,0x5e,0x15,0x46,0x57,0xa7,0x8d,0x9d,0x84,
    0x90,0xd8,0xab,0x00,0x8c,0xbc,0xd3,0x0a,0xf7,0xe4,0x58,0x05,0xb8,0xb3,0x45,0x06,
    0xd0,0x2c,0x1e,0x8f,0xca,0x3f,0x0f,0x02,0xc1,0xaf,0xbd,0x03,0x01,0x13,0x8a,0x6b,
    0x3a,0x91,0x11,0x41,0x4f,0x67,0xdc,0xea,0x97,0xf2,0xcf,0xce,0xf0,0xb4,0xe6,0x73,
    0x96,0xac,0x74,0x22,0xe7,0xad,0x35,0x85,0xe2,0xf9,0x37,0xe8,0x1c,0x75,0xdf,0x6e,
    0x47,0xf1,0x1a,0x71,0x1d,0x29,0xc5,0x89,0x6f,0xb7,0x62,0x0e,0xaa,0x18,0xbe,0x1b,
    0xfc,0x56,0x3e,0x4b,0xc6,0xd2,0x79,0x20,0x9a,0xdb,0xc0,0xfe,0x78,0xcd,0x5a,0xf4,
    0x1f,0xdd,0xa8,0x33,0x88,0x07,0xc7,0x31,0xb1,0x12,0x10,0x59,0x27,0x80,0xec,0x5f,
    0x60,0x51,0x7f,0xa9,0x19,0xb5,0x4a,0x0d,0x2d,0xe5,0x7a,0x9f,0x93,0xc9,0x9c,0xef,
    0xa0,0xe0,0x3b,0x4d,0xae,0x2a,0xf5,0xb0,0xc8,0xeb,0xbb,0x3c,0x83,0x53,0x99,0x61,
    0x17,0x2b,0x04,0x7e,0xba,0x77,0xd6,0x26,0xe1,0x69,0x14,0x63,0x55,0x21,0x0c,0x7d
};

static uint8_t xtime(uint8_t x) {
    return (uint8_t)((x << 1) ^ ((x & 0x80) ? 0x1b : 0x00));
}

static uint8_t gmul(uint8_t a, uint8_t b) {
    uint8_t p = 0;
    for (int i = 0; i < 8; i++) {
        if (b & 1) p ^= a;
        a = xtime(a);
        b >>= 1;
    }
    return p;
}

typedef struct {
    uint8_t rk[11][16];
} Aes128Ctx;

static void aes128_init(Aes128Ctx* ctx, const uint8_t key[16]) {
    memcpy(ctx->rk[0], key, 16);
    uint8_t rcon = 1;
    for (int r = 1; r <= 10; r++) {
        const uint8_t* prev = ctx->rk[r - 1];
        uint8_t* cur = ctx->rk[r];
        uint8_t t[4] = {
            (uint8_t)(AES_SBOX[prev[13]] ^ rcon),
            AES_SBOX[prev[14]],
            AES_SBOX[prev[15]],
            AES_SBOX[prev[12]],
        };
        rcon = xtime(rcon);
        for (int i = 0; i < 4; i++) cur[i] = prev[i] ^ t[i];
        for (int i = 4; i < 16; i++) cur[i] = prev[i] ^ cur[i - 4];
    }
}

static void add_round_key(uint8_t s[16], const uint8_t rk[16]) {
    for (int i = 0; i < 16; i++) s[i] ^= rk[i];
}

static void aes128_encrypt_block(const Aes128Ctx* ctx, uint8_t b[16]) {
#if defined(__ARM_FEATURE_CRYPTO)
    uint8x16_t s = vld1q_u8(b);
    for (int r = 0; r < 9; r++) {
        s = vaeseq_u8(s, vld1q_u8(ctx->rk[r]));
        s = vaesmcq_u8(s);
    }
    s = vaeseq_u8(s, vld1q_u8(ctx->rk[9]));
    s = veorq_u8(s, vld1q_u8(ctx->rk[10]));
    vst1q_u8(b, s);
#else
    add_round_key(b, ctx->rk[0]);
    for (int r = 1; r <= 10; r++) {
        for (int i = 0; i < 16; i++) b[i] = AES_SBOX[b[i]];
        uint8_t t;
        t = b[1]; b[1] = b[5]; b[5] = b[9]; b[9] = b[13]; b[13] = t;
        t = b[2]; b[2] = b[10]; b[10] = t; t = b[6]; b[6] = b[14]; b[14] = t;
        t = b[15]; b[15] = b[11]; b[11] = b[7]; b[7] = b[3]; b[3] = t;
        if (r < 10) {
            for (int c = 0; c < 4; c++) {
                uint8_t* col = &b[c * 4];
                uint8_t a0 = col[0], a1 = col[1], a2 = col[2], a3 = col[3];
                uint8_t al = a0 ^ a1 ^ a2 ^ a3;
                col[0] ^= al ^ xtime(a0 ^ a1);
                col[1] ^= al ^ xtime(a1 ^ a2);
                col[2] ^= al ^ xtime(a2 ^ a3);
                col[3] ^= al ^ xtime(a3 ^ a0);
            }
        }
        add_round_key(b, ctx->rk[r]);
    }
#endif
}

static void aes128_decrypt_block(const Aes128Ctx* ctx, uint8_t b[16]) {
    add_round_key(b, ctx->rk[10]);
    for (int r = 9; r >= 0; r--) {
        uint8_t t;
        t = b[13]; b[13] = b[9]; b[9] = b[5]; b[5] = b[1]; b[1] = t;
        t = b[2]; b[2] = b[10]; b[10] = t; t = b[6]; b[6] = b[14]; b[14] = t;
        t = b[3]; b[3] = b[7]; b[7] = b[11]; b[11] = b[15]; b[15] = t;
        for (int i = 0; i < 16; i++) b[i] = AES_INV_SBOX[b[i]];
        add_round_key(b, ctx->rk[r]);
        if (r > 0) {
            for (int c = 0; c < 4; c++) {
                uint8_t* col = &b[c * 4];
                uint8_t a0 = col[0], a1 = col[1], a2 = col[2], a3 = col[3];
                col[0] = gmul(a0, 0x0e) ^ gmul(a1, 0x0b) ^ gmul(a2, 0x0d) ^ gmul(a3, 0x09);
                col[1] = gmul(a0, 0x09) ^ gmul(a1, 0x0e) ^ gmul(a2, 0x0b) ^ gmul(a3, 0x0d);
                col[2] = gmul(a0, 0x0d) ^ gmul(a1, 0x09) ^ gmul(a2, 0x0e) ^ gmul(a3, 0x0b);
                col[3] = gmul(a0, 0x0b) ^ gmul(a1, 0x0d) ^ gmul(a2, 0x09) ^ gmul(a3, 0x0e);
            }
        }
    }
}

static void aes128_decrypt_ecb(const Aes128Ctx* ctx, uint8_t* data, size_t len) {
    for (size_t i = 0; i + 16 <= len; i += 16) {
        aes128_decrypt_block(ctx, data + i);
    }
}

static void aes128_ctr_apply(
    const Aes128Ctx* ctx,
    const uint8_t upper[8],
    uint64_t offset,
    uint8_t* data,
    size_t len
) {
    uint64_t block = offset / 16;
    size_t skip = (size_t)(offset % 16);
    size_t pos = 0;

    if (skip > 0 && len > 0) {
        uint8_t ks[16];
        memcpy(ks, upper, 8);
        u64be_write(ks + 8, block);
        aes128_encrypt_block(ctx, ks);
        size_t n = 16 - skip;
        if (n > len) n = len;
        for (size_t i = 0; i < n; i++) data[i] ^= ks[skip + i];
        pos += n;
        block++;
    }

#if defined(__ARM_FEATURE_CRYPTO)
    if (len - pos >= 64) {
        uint8x16_t rk_v[11];
        for (int r = 0; r < 11; r++) rk_v[r] = vld1q_u8(ctx->rk[r]);
        while (len - pos >= 64) {
            uint8_t c0[16], c1[16], c2[16], c3[16];
            memcpy(c0, upper, 8); u64be_write(c0 + 8, block);
            memcpy(c1, upper, 8); u64be_write(c1 + 8, block + 1);
            memcpy(c2, upper, 8); u64be_write(c2 + 8, block + 2);
            memcpy(c3, upper, 8); u64be_write(c3 + 8, block + 3);
            uint8x16_t s0 = vld1q_u8(c0), s1 = vld1q_u8(c1), s2 = vld1q_u8(c2), s3 = vld1q_u8(c3);
            for (int r = 0; r < 9; r++) {
                s0 = vaesmcq_u8(vaeseq_u8(s0, rk_v[r]));
                s1 = vaesmcq_u8(vaeseq_u8(s1, rk_v[r]));
                s2 = vaesmcq_u8(vaeseq_u8(s2, rk_v[r]));
                s3 = vaesmcq_u8(vaeseq_u8(s3, rk_v[r]));
            }
            s0 = veorq_u8(vaeseq_u8(s0, rk_v[9]), rk_v[10]);
            s1 = veorq_u8(vaeseq_u8(s1, rk_v[9]), rk_v[10]);
            s2 = veorq_u8(vaeseq_u8(s2, rk_v[9]), rk_v[10]);
            s3 = veorq_u8(vaeseq_u8(s3, rk_v[9]), rk_v[10]);
            vst1q_u8(data + pos,      veorq_u8(vld1q_u8(data + pos), s0));
            vst1q_u8(data + pos + 16, veorq_u8(vld1q_u8(data + pos + 16), s1));
            vst1q_u8(data + pos + 32, veorq_u8(vld1q_u8(data + pos + 32), s2));
            vst1q_u8(data + pos + 48, veorq_u8(vld1q_u8(data + pos + 48), s3));
            pos += 64;
            block += 4;
        }
    }
#endif

    while (pos < len) {
        uint8_t ks[16];
        memcpy(ks, upper, 8);
        u64be_write(ks + 8, block);
        aes128_encrypt_block(ctx, ks);
        size_t n = len - pos;
        if (n > 16) n = 16;
        for (size_t i = 0; i < n; i++) data[pos + i] ^= ks[i];
        pos += n;
        block++;
    }
}

static void xts_decrypt_nintendo(
    const Aes128Ctx* k1,
    const Aes128Ctx* k2,
    uint8_t* data,
    size_t len,
    size_t sector_size,
    uint64_t first_sector
) {
    uint64_t sec_idx = first_sector;
    for (size_t s_off = 0; s_off < len; s_off += sector_size, sec_idx++) {
        size_t s_len = len - s_off;
        if (s_len > sector_size) s_len = sector_size;
        uint8_t tweak[16];
        memset(tweak, 0, 8);
        u64be_write(tweak + 8, sec_idx);
        aes128_encrypt_block(k2, tweak);
        for (size_t b = 0; b + 16 <= s_len; b += 16) {
            uint8_t* blk = data + s_off + b;
            uint8_t tmp[16];
            for (int j = 0; j < 16; j++) tmp[j] = blk[j] ^ tweak[j];
            aes128_decrypt_block(k1, tmp);
            for (int j = 0; j < 16; j++) blk[j] = tmp[j] ^ tweak[j];

            uint8_t carry = 0;
            for (int j = 0; j < 16; j++) {
                uint8_t nc = tweak[j] >> 7;
                tweak[j] = (uint8_t)((tweak[j] << 1) | carry);
                carry = nc;
            }
            if (carry) tweak[0] ^= 0x87;
        }
    }
}

#ifdef KANSO_UNPACK_TEST
void kanso_test_aes128_encrypt_block(const uint8_t key[16], uint8_t block[16]) {
    Aes128Ctx ctx;
    aes128_init(&ctx, key);
    aes128_encrypt_block(&ctx, block);
    zero_volatile(&ctx, sizeof(ctx));
}

void kanso_test_aes128_decrypt_block(const uint8_t key[16], uint8_t block[16]) {
    Aes128Ctx ctx;
    aes128_init(&ctx, key);
    aes128_decrypt_block(&ctx, block);
    zero_volatile(&ctx, sizeof(ctx));
}

void kanso_test_aes128_ctr(const uint8_t key[16], const uint8_t upper[8], uint64_t offset, uint8_t* data, uint64_t len) {
    Aes128Ctx ctx;
    aes128_init(&ctx, key);
    aes128_ctr_apply(&ctx, upper, offset, data, (size_t)len);
    zero_volatile(&ctx, sizeof(ctx));
}

void kanso_test_xts_decrypt(const uint8_t hk[32], uint8_t* data, uint64_t len, uint64_t sector_size, uint64_t first_sector) {
    Aes128Ctx k1, k2;
    aes128_init(&k1, hk);
    aes128_init(&k2, hk + 16);
    xts_decrypt_nintendo(&k1, &k2, data, (size_t)len, (size_t)sector_size, first_sector);
    zero_volatile(&k1, sizeof(k1));
    zero_volatile(&k2, sizeof(k2));
}
#endif

/* ---------- KeyStore ---------- */

#define MAX_KEY_REVS 32
#define MAX_TITLE_KEYS 128

typedef struct {
    bool has_header_key;
    uint8_t header_key[32];
    bool has_titlekek[MAX_KEY_REVS];
    uint8_t titlekek[MAX_KEY_REVS][16];
    bool has_kak[3][MAX_KEY_REVS];
    uint8_t kak[3][MAX_KEY_REVS][16];
    struct {
        uint8_t rights_id[16];
        uint8_t enc_key[16];
    } title_keys[MAX_TITLE_KEYS];
    size_t title_key_count;
} KeyStore;

static int hex_val(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

static bool parse_hex_bytes(const char* hex, uint8_t* out, size_t expected_len) {
    size_t sl = strlen(hex);
    while (sl > 0 && isspace((unsigned char)hex[sl - 1])) sl--;
    if (sl != expected_len * 2) return false;
    for (size_t i = 0; i < expected_len; i++) {
        int hi = hex_val(hex[2 * i]), lo = hex_val(hex[2 * i + 1]);
        if (hi < 0 || lo < 0) return false;
        out[i] = (uint8_t)((hi << 4) | lo);
    }
    return true;
}

static bool load_prod_keys(const char* keys_override, const char* sd_prefix, KeyStore* ks, KansoUnpackProgress* prog) {
    memset(ks, 0, sizeof(*ks));
    const char* candidates[5] = {
        keys_override,
        "/switch/prod.keys",
        "/prod.keys",
        "/kanso/prod.keys",
        "/nx2-flow/prod.keys",
    };

    FILE* f = NULL;
    char tried_buf[1024];
    for (int i = 0; i < 5; i++) {
        if (!candidates[i]) continue;
        make_sd_path(sd_prefix, candidates[i], tried_buf, sizeof(tried_buf));
        f = fopen(tried_buf, "rb");
        if (f) break;
    }
    if (!f) {
        set_prog_error(prog, "prod.keys not found (/switch/prod.keys or /prod.keys)");
        return false;
    }

    char line[512];
    while (fgets(line, sizeof(line), f)) {
        char* eq = strchr(line, '=');
        if (!eq) continue;
        *eq = '\0';
        char* name = line;
        while (*name && isspace((unsigned char)*name)) name++;
        char* name_end = eq;
        while (name_end > name && isspace((unsigned char)name_end[-1])) *--name_end = '\0';
        for (char* p = name; *p; p++) *p = (char)tolower((unsigned char)*p);

        char* val = eq + 1;
        while (*val && isspace((unsigned char)*val)) val++;

        if (strcmp(name, "header_key") == 0) {
            if (parse_hex_bytes(val, ks->header_key, 32)) ks->has_header_key = true;
        } else if (strncmp(name, "titlekek_", 9) == 0 && strlen(name) == 11) {
            int hi = hex_val(name[9]), lo = hex_val(name[10]);
            if (hi >= 0 && lo >= 0) {
                int rev = (hi << 4) | lo;
                if (rev < MAX_KEY_REVS && parse_hex_bytes(val, ks->titlekek[rev], 16)) {
                    ks->has_titlekek[rev] = true;
                }
            }
        } else {
            static const char* area_names[3] = {
                "key_area_key_application_",
                "key_area_key_ocean_",
                "key_area_key_system_",
            };
            for (int a = 0; a < 3; a++) {
                size_t pl = strlen(area_names[a]);
                if (strncmp(name, area_names[a], pl) == 0 && strlen(name) == pl + 2) {
                    int hi = hex_val(name[pl]), lo = hex_val(name[pl + 1]);
                    if (hi >= 0 && lo >= 0) {
                        int rev = (hi << 4) | lo;
                        if (rev < MAX_KEY_REVS && parse_hex_bytes(val, ks->kak[a][rev], 16)) {
                            ks->has_kak[a][rev] = true;
                        }
                    }
                }
            }
        }
    }
    fclose(f);
    if (!ks->has_header_key) {
        set_prog_error(prog, "prod.keys missing header_key");
        return false;
    }
    return true;
}

static void ks_add_title_key(KeyStore* ks, const uint8_t rid[16], const uint8_t enc[16]) {
    for (size_t i = 0; i < ks->title_key_count; i++) {
        if (memcmp(ks->title_keys[i].rights_id, rid, 16) == 0) {
            memcpy(ks->title_keys[i].enc_key, enc, 16);
            return;
        }
    }
    if (ks->title_key_count < MAX_TITLE_KEYS) {
        memcpy(ks->title_keys[ks->title_key_count].rights_id, rid, 16);
        memcpy(ks->title_keys[ks->title_key_count].enc_key, enc, 16);
        ks->title_key_count++;
    }
}

static bool ks_find_title_key(const KeyStore* ks, const uint8_t rid[16], uint8_t out[16]) {
    for (size_t i = 0; i < ks->title_key_count; i++) {
        if (memcmp(ks->title_keys[i].rights_id, rid, 16) == 0) {
            memcpy(out, ks->title_keys[i].enc_key, 16);
            return true;
        }
    }
    return false;
}

/* ---------- Storage / Package / NCA / NCZ ---------- */

static bool file_read_at(FILE* f, uint64_t base_off, uint64_t rel_off, void* buf, size_t len) {
    if (len == 0) return true;
    if (fseeko(f, (off_t)(base_off + rel_off), SEEK_SET) != 0) return false;
    return fread(buf, 1, len, f) == len;
}

typedef struct {
    char name[128];
    uint64_t offset;
    uint64_t size;
} PfsEntry;

static bool read_pfs0_entries(FILE* f, uint64_t pfs_base, uint64_t pfs_size, PfsEntry** out_entries, size_t* out_count) {
    uint8_t h16[16];
    if (pfs_size < 16 || !file_read_at(f, pfs_base, 0, h16, 16)) return false;
    if (memcmp(h16, "PFS0", 4) != 0) return false;
    uint64_t count = u32le(h16, 4);
    uint64_t str_len = u32le(h16, 8);
    uint64_t hdr_size = 16 + count * 24 + str_len;
    if (count > 65536 || hdr_size > pfs_size || hdr_size > (16u << 20)) return false;

    uint8_t* hdr = (uint8_t*)malloc((size_t)hdr_size);
    if (!hdr) return false;
    if (!file_read_at(f, pfs_base, 0, hdr, (size_t)hdr_size)) {
        free(hdr);
        return false;
    }

    const uint8_t* st = hdr + 16 + count * 24;
    PfsEntry* entries = (PfsEntry*)calloc((size_t)(count ? count : 1), sizeof(PfsEntry));
    if (!entries) {
        free(hdr);
        return false;
    }

    bool ok = true;
    for (size_t i = 0; i < (size_t)count; i++) {
        size_t e = 16 + 24 * i;
        uint64_t off = hdr_size + u64le(hdr, e);
        uint64_t sz = u64le(hdr, e + 8);
        uint32_t noff = u32le(hdr, e + 16);
        if (noff >= str_len || off > pfs_size || sz > pfs_size - off) {
            ok = false;
            break;
        }
        size_t max_name = (size_t)(str_len - noff);
        size_t nlen = 0;
        while (nlen < max_name && st[noff + nlen] != '\0') nlen++;
        if (nlen >= sizeof(entries[i].name)) nlen = sizeof(entries[i].name) - 1;
        memcpy(entries[i].name, st + noff, nlen);
        entries[i].name[nlen] = '\0';
        entries[i].offset = off;
        entries[i].size = sz;
    }

    free(hdr);
    if (!ok) {
        free(entries);
        return false;
    }
    *out_entries = entries;
    *out_count = (size_t)count;
    return true;
}

typedef struct {
    uint64_t start;
    uint64_t end;
    uint64_t stream_off;
    bool ctr;
} NczSec;

typedef struct {
    bool is_ncz;
    bool is_block;
    bool packed;
    FILE* pkg_file;
    uint64_t entry_off;
    uint64_t entry_size;
    uint64_t virtual_size;

    NczSec* secs;
    size_t sec_count;

    // NCZBLOCK
    uint32_t block_shift;
    uint64_t block_total;
    uint64_t block_count;
    uint64_t* block_offsets; // block_count + 1
    struct {
        uint64_t idx;
        bool valid;
        uint8_t* data;
        size_t len;
    } block_cache[4];
    int block_cache_next;

    // Solid NCZ fallback buffer/file (only created on demand for random reads)
    bool solid_ready;
    uint64_t solid_at;
    uint64_t solid_stream_sum;
    uint8_t* solid_mem;
    size_t solid_mem_len;
    FILE* solid_tmp_file;
    char solid_tmp_path[1024];
    bool solid_encrypted;
    uint8_t header_4000[0x4000];
} NcaDataSource;

static void nca_source_close(NcaDataSource* src) {
    if (!src) return;
    free(src->secs);
    free(src->block_offsets);
    for (int i = 0; i < 4; i++) free(src->block_cache[i].data);
    free(src->solid_mem);
    if (src->solid_tmp_file) fclose(src->solid_tmp_file);
    if (src->solid_tmp_path[0]) unlink(src->solid_tmp_path);
    memset(src, 0, sizeof(*src));
}

static bool ncz_open_source(NcaDataSource* src, FILE* pkg_file, uint64_t off, uint64_t size, const char* tmp_dir, int tmp_id, KansoUnpackProgress* prog) {
    memset(src, 0, sizeof(*src));
    src->is_ncz = true;
    src->pkg_file = pkg_file;
    src->entry_off = off;
    src->entry_size = size;

    if (size < 0x4010 || !file_read_at(pkg_file, off, 0, src->header_4000, 0x4000)) {
        set_prog_error(prog, "Truncated NCZ header");
        return false;
    }

    uint8_t sec_hdr[16];
    if (!file_read_at(pkg_file, off, 0x4000, sec_hdr, 16) || memcmp(sec_hdr, "NCZSECTN", 8) != 0) {
        set_prog_error(prog, "Missing NCZSECTN header");
        return false;
    }
    uint64_t count = u64le(sec_hdr, 8);
    if (count == 0 || count > (1u << 16)) {
        set_prog_error(prog, "Invalid NCZ section count");
        return false;
    }
    uint64_t tbl_bytes = count * 0x40;
    if (0x4010 + tbl_bytes > size) {
        set_prog_error(prog, "NCZ section table truncated");
        return false;
    }
    uint8_t* tbl = (uint8_t*)malloc((size_t)tbl_bytes);
    if (!tbl || !file_read_at(pkg_file, off, 0x4010, tbl, (size_t)tbl_bytes)) {
        free(tbl);
        set_prog_error(prog, "Failed reading NCZ section table");
        return false;
    }

    src->secs = (NczSec*)calloc((size_t)count, sizeof(NczSec));
    src->sec_count = (size_t)count;
    uint64_t stream_sum = 0;
    uint64_t max_end = 0x4000;
    for (size_t i = 0; i < (size_t)count; i++) {
        const uint8_t* e = tbl + i * 0x40;
        uint64_t s_off = u64le(e, 0);
        uint64_t s_size = u64le(e, 8);
        uint64_t s_kind = u64le(e, 16);
        src->secs[i].start = s_off;
        src->secs[i].end = s_off + s_size;
        src->secs[i].stream_off = stream_sum;
        src->secs[i].ctr = (s_kind == 3 || s_kind == 4);
        stream_sum += s_size;
        if (src->secs[i].end > max_end) max_end = src->secs[i].end;
    }
    free(tbl);

    src->virtual_size = max_end;
    uint64_t span_len = max_end - 0x4000;
    uint64_t pos = 0x4010 + tbl_bytes;

    uint8_t magic8[8] = {0};
    if (pos + 8 <= size) file_read_at(pkg_file, off, pos, magic8, 8);
    if (memcmp(magic8, "NCZBLOCK", 8) == 0) {
        uint8_t bh[24];
        if (pos + 24 > size || !file_read_at(pkg_file, off, pos, bh, 24)) {
            set_prog_error(prog, "Truncated NCZBLOCK header");
            return false;
        }
        uint8_t ver = bh[8], btype = bh[9], exp = bh[11];
        uint64_t nblocks = u32le(bh, 12);
        uint64_t total = u64le(bh, 16);
        if ((ver != 1 && ver != 2) || btype != 1 || exp < 12 || exp > 30) {
            set_prog_error(prog, "Unsupported NCZBLOCK version or block size");
            return false;
        }
        if (total == span_len) src->packed = false;
        else if (total == stream_sum) src->packed = true;
        else {
            set_prog_error(prog, "NCZBLOCK total size mismatch");
            return false;
        }
        if (pos + 24 + nblocks * 4 > size) {
            set_prog_error(prog, "NCZBLOCK sizes past EOF");
            return false;
        }
        uint8_t* sz_raw = (uint8_t*)malloc((size_t)(nblocks * 4));
        if (!sz_raw || !file_read_at(pkg_file, off, pos + 24, sz_raw, (size_t)(nblocks * 4))) {
            free(sz_raw);
            set_prog_error(prog, "Failed reading NCZBLOCK table");
            return false;
        }
        src->block_offsets = (uint64_t*)malloc((size_t)((nblocks + 1) * sizeof(uint64_t)));
        uint64_t cur = pos + 24 + nblocks * 4;
        src->block_offsets[0] = cur;
        for (uint64_t i = 0; i < nblocks; i++) {
            uint64_t cs = u32le(sz_raw, (size_t)(i * 4));
            cur += cs;
            src->block_offsets[i + 1] = cur;
        }
        free(sz_raw);
        if (cur > size) {
            set_prog_error(prog, "NCZBLOCK compressed data truncated");
            return false;
        }
        src->is_block = true;
        src->block_shift = exp;
        src->block_total = total;
        src->block_count = nblocks;
    } else {
        src->is_block = false;
        src->solid_at = pos;
        src->solid_stream_sum = stream_sum;
        snprintf(src->solid_tmp_path, sizeof(src->solid_tmp_path), "%s/.kanso_ncz_tmp_%d.bin", tmp_dir, tmp_id);
    }
    return true;
}

static bool ncz_decode_block(NcaDataSource* src, uint64_t idx, const uint8_t** out_ptr, size_t* out_len) {
    for (int i = 0; i < 4; i++) {
        if (src->block_cache[i].valid && src->block_cache[i].idx == idx) {
            *out_ptr = src->block_cache[i].data;
            *out_len = src->block_cache[i].len;
            return true;
        }
    }
    uint64_t bs = 1ULL << src->block_shift;
    uint64_t rem = src->block_total - idx * bs;
    size_t want = (size_t)(rem < bs ? rem : bs);
    uint64_t c_start = src->block_offsets[idx];
    size_t c_len = (size_t)(src->block_offsets[idx + 1] - c_start);

    uint8_t* raw = (uint8_t*)malloc(c_len ? c_len : 1);
    uint8_t* out = (uint8_t*)malloc(want ? want : 1);
    if (!raw || !out) {
        free(raw);
        free(out);
        return false;
    }
    if (!file_read_at(src->pkg_file, src->entry_off, c_start, raw, c_len)) {
        free(raw);
        free(out);
        return false;
    }
    if (c_len == want) {
        memcpy(out, raw, want);
    } else {
        size_t res = ZSTD_decompress(out, want, raw, c_len);
        if (ZSTD_isError(res) || res != want) {
            free(raw);
            free(out);
            return false;
        }
    }
    free(raw);

    int slot = src->block_cache_next & 3;
    src->block_cache_next++;
    free(src->block_cache[slot].data);
    src->block_cache[slot].idx = idx;
    src->block_cache[slot].valid = true;
    src->block_cache[slot].data = out;
    src->block_cache[slot].len = want;

    *out_ptr = out;
    *out_len = want;
    return true;
}

static bool ncz_read_block_stream_range(NcaDataSource* src, uint64_t stream_off, uint8_t* dst, size_t len) {
    size_t pos = 0;
    uint64_t bs = 1ULL << src->block_shift;
    uint64_t mask = bs - 1;
    while (pos < len) {
        uint64_t s = stream_off + pos;
        uint64_t blk = s >> src->block_shift;
        size_t within = (size_t)(s & mask);
        const uint8_t* ptr = NULL;
        size_t blen = 0;
        if (!ncz_decode_block(src, blk, &ptr, &blen) || within >= blen) return false;
        size_t n = blen - within;
        if (n > len - pos) n = len - pos;
        memcpy(dst + pos, ptr + within, n);
        pos += n;
    }
    return true;
}

static bool ncz_ensure_solid_decoded(
    NcaDataSource* src,
    volatile int* cancel_flag,
    KansoUnpackProgress* prog
) {
    if (src->solid_ready) return true;
    uint64_t span_len = src->virtual_size - 0x4000;
    bool to_mem = (src->solid_stream_sum <= (8u << 20)) && (span_len <= (8u << 20));
    FILE* tf = NULL;
    size_t mem_cap = 0;
    if (to_mem) {
        mem_cap = (size_t)(span_len > src->solid_stream_sum ? span_len : src->solid_stream_sum);
        src->solid_mem = (uint8_t*)malloc(mem_cap ? mem_cap : 1);
        if (!src->solid_mem) to_mem = false;
    }
    if (!to_mem) {
        tf = fopen(src->solid_tmp_path, "w+b");
        if (!tf) {
            set_prog_error(prog, "Cannot create temp NSZ stream file");
            return false;
        }
        setvbuf(tf, NULL, _IOFBF, 512 * 1024);
        src->solid_tmp_file = tf;
    }

    ZSTD_DStream* zs = ZSTD_createDStream();
    if (!zs) {
        set_prog_error(prog, "ZSTD_createDStream failed");
        return false;
    }
    ZSTD_initDStream(zs);

    size_t in_cap = 512 * 1024;
    size_t out_cap = 1024 * 1024;
    uint8_t* in_buf = (uint8_t*)malloc(in_cap);
    uint8_t* out_buf = (uint8_t*)malloc(out_cap);
    if (!in_buf || !out_buf) {
        free(in_buf);
        free(out_buf);
        ZSTD_freeDStream(zs);
        set_prog_error(prog, "Out of memory allocating NSZ stream buffers");
        return false;
    }

    if (prog && !to_mem) {
        prog->bytes_total = (src->solid_stream_sum > 0) ? src->solid_stream_sum : span_len;
        prog->bytes_done = 0;
        set_prog_phase(prog, "Decompressing NSZ");
    }

    uint64_t in_pos = src->solid_at;
    uint64_t in_end = src->entry_size;
    uint64_t written = 0;
    bool ok = true;

    while (in_pos < in_end) {
        if (cancel_flag && *cancel_flag) { ok = false; break; }
        size_t to_read = (in_end - in_pos < in_cap) ? (size_t)(in_end - in_pos) : in_cap;
        if (!file_read_at(src->pkg_file, src->entry_off, in_pos, in_buf, to_read)) {
            set_prog_error(prog, "Read error during solid NSZ decompress");
            ok = false;
            break;
        }
        in_pos += to_read;
        ZSTD_inBuffer zi = { in_buf, to_read, 0 };
        while (zi.pos < zi.size) {
            if (cancel_flag && *cancel_flag) { ok = false; break; }
            ZSTD_outBuffer zo = { out_buf, out_cap, 0 };
            size_t ret = ZSTD_decompressStream(zs, &zo, &zi);
            if (ZSTD_isError(ret)) {
                set_prog_error(prog, "Zstd decompress error: %s", ZSTD_getErrorName(ret));
                ok = false;
                break;
            }
            if (zo.pos > 0) {
                if (to_mem) {
                    if (written + zo.pos > mem_cap) {
                        set_prog_error(prog, "Solid NSZ memory buffer overflow");
                        ok = false;
                        break;
                    }
                    memcpy(src->solid_mem + written, out_buf, zo.pos);
                } else {
                    if (fwrite(out_buf, 1, zo.pos, tf) != zo.pos) {
                        set_prog_error(prog, "Write failed on temp NSZ stream (SD full?)");
                        ok = false;
                        break;
                    }
                    if (prog) prog->bytes_done = written + zo.pos;
                }
                written += zo.pos;
            }
            if (ret == 0) goto solid_done;
        }
        if (!ok) break;
    }
solid_done:
    free(in_buf);
    free(out_buf);
    ZSTD_freeDStream(zs);
    if (!ok) return false;
    if (tf) fflush(tf);
    src->solid_mem_len = (size_t)written;
    src->packed = (written != span_len && written == src->solid_stream_sum);
    src->solid_ready = true;
    return true;
}

static bool ncz_read_plain(
    NcaDataSource* src,
    uint64_t abs_off,
    uint8_t* dst,
    size_t len,
    volatile int* cancel_flag,
    KansoUnpackProgress* prog
) {
    if (abs_off + len > src->virtual_size) return false;
    size_t head = 0;
    if (abs_off < 0x4000) {
        size_t avail = (size_t)(0x4000 - abs_off);
        head = avail < len ? avail : len;
        memcpy(dst, src->header_4000 + abs_off, head);
    }
    if (head == len) return true;

    uint64_t rem_off = abs_off + head;
    uint8_t* rem_dst = dst + head;
    size_t rem_len = len - head;

    if (!src->is_block) {
        if (!ncz_ensure_solid_decoded(src, cancel_flag, prog)) return false;
    }

    if (!src->packed) {
        uint64_t soff = rem_off - 0x4000;
        if (src->is_block) return ncz_read_block_stream_range(src, soff, rem_dst, rem_len);
        if (src->solid_mem) {
            if (soff + rem_len > src->solid_mem_len) return false;
            memcpy(rem_dst, src->solid_mem + soff, rem_len);
            return true;
        }
        return file_read_at(src->solid_tmp_file, 0, soff, rem_dst, rem_len);
    }

    memset(rem_dst, 0, rem_len);
    uint64_t end = rem_off + rem_len;
    for (size_t i = 0; i < src->sec_count; i++) {
        const NczSec* s = &src->secs[i];
        if (s->end <= rem_off || s->start >= end) continue;
        uint64_t a = s->start > rem_off ? s->start : rem_off;
        uint64_t b = s->end < end ? s->end : end;
        uint64_t soff = s->stream_off + (a - s->start);
        size_t n = (size_t)(b - a);
        uint8_t* outp = rem_dst + (a - rem_off);
        if (src->is_block) {
            if (!ncz_read_block_stream_range(src, soff, outp, n)) return false;
        } else if (src->solid_mem) {
            if (soff + n > src->solid_mem_len) return false;
            memcpy(outp, src->solid_mem + soff, n);
        } else {
            if (!file_read_at(src->solid_tmp_file, 0, soff, outp, n)) return false;
        }
    }
    return true;
}

/* ---------- NCA3 Parser ---------- */

typedef struct {
    bool valid;
    uint64_t start;
    uint64_t end;
    uint8_t fs_type;
    uint8_t hash_type;
    uint8_t encryption;
    uint8_t upper[8];
    uint8_t raw[0x200];
} NcaSectionInfo;

typedef struct {
    NcaDataSource src;
    uint8_t content_type; // 0=Program, 1=Meta, 2=Control
    uint64_t title_id;
    uint8_t key_generation;
    uint8_t key_area;
    uint8_t rights_id[16];
    uint8_t enc_key_area[4][16];
    NcaSectionInfo sections[4];
    bool has_ctr_key;
    Aes128Ctx ctr_ctx;
} NcaFile;

static void nca_close(NcaFile* n) {
    if (!n) return;
    nca_source_close(&n->src);
    zero_volatile(n, sizeof(*n));
}

static bool nca_open(
    NcaFile* out,
    KeyStore* ks,
    FILE* pkg_file,
    uint64_t entry_off,
    uint64_t entry_size,
    bool is_ncz,
    const char* tmp_dir,
    int tmp_id,
    KansoUnpackProgress* prog
) {
    memset(out, 0, sizeof(*out));
    if (is_ncz) {
        if (!ncz_open_source(&out->src, pkg_file, entry_off, entry_size, tmp_dir, tmp_id, prog)) return false;
    } else {
        out->src.is_ncz = false;
        out->src.pkg_file = pkg_file;
        out->src.entry_off = entry_off;
        out->src.entry_size = entry_size;
        out->src.virtual_size = entry_size;
        if (entry_size < 0xC00 || !file_read_at(pkg_file, entry_off, 0, out->src.header_4000, 0xC00)) {
            set_prog_error(prog, "Truncated NCA header");
            return false;
        }
    }

    uint8_t h[0xC00];
    memcpy(h, out->src.header_4000, 0xC00);
    Aes128Ctx hk1, hk2;
    aes128_init(&hk1, ks->header_key);
    aes128_init(&hk2, ks->header_key + 16);
    xts_decrypt_nintendo(&hk1, &hk2, h, 0xC00, 0x200, 0);
    zero_volatile(&hk1, sizeof(hk1));
    zero_volatile(&hk2, sizeof(hk2));

    if (memcmp(h + 0x200, "NCA3", 4) != 0) {
        set_prog_error(prog, "Not an NCA3 header (wrong header_key in prod.keys?)");
        zero_volatile(h, sizeof(h));
        nca_close(out);
        return false;
    }

    out->content_type = h[0x205];
    out->title_id = u64le(h, 0x210);
    out->key_generation = h[0x206] > h[0x220] ? h[0x206] : h[0x220];
    out->key_area = h[0x207];
    memcpy(out->rights_id, h + 0x230, 16);
    for (int i = 0; i < 4; i++) memcpy(out->enc_key_area[i], h + 0x300 + 16 * i, 16);

    for (int i = 0; i < 4; i++) {
        uint64_t st = (uint64_t)u32le(h, 0x240 + 16 * i) * 0x200ULL;
        uint64_t en = (uint64_t)u32le(h, 0x244 + 16 * i) * 0x200ULL;
        if (st == 0 && en == 0) continue;
        if (st == 0 || en <= st || en > out->src.virtual_size) {
            set_prog_error(prog, "Invalid NCA section bounds");
            zero_volatile(h, sizeof(h));
            nca_close(out);
            return false;
        }
        NcaSectionInfo* s = &out->sections[i];
        s->valid = true;
        s->start = st;
        s->end = en;
        memcpy(s->raw, h + 0x400 + 0x200 * i, 0x200);
        s->fs_type = s->raw[2];
        s->hash_type = s->raw[3];
        s->encryption = s->raw[4];
        u64be_write(s->upper, u64le(s->raw, 0x140));
    }

    zero_volatile(h, sizeof(h));
    return true;
}

static bool nca_derive_ctr_key(NcaFile* n, const KeyStore* ks, KansoUnpackProgress* prog) {
    if (n->has_ctr_key) return true;
    uint8_t rev = n->key_generation > 0 ? (uint8_t)(n->key_generation - 1) : 0;
    if (rev >= MAX_KEY_REVS) {
        set_prog_error(prog, "Unsupported key revision %u", rev);
        return false;
    }

    bool has_rid = false;
    for (int i = 0; i < 16; i++) if (n->rights_id[i] != 0) has_rid = true;

    uint8_t sec_key[16];
    if (has_rid) {
        if (!ks->has_titlekek[rev]) {
            set_prog_error(prog, "prod.keys missing titlekek_%02x", rev);
            return false;
        }
        if (!ks_find_title_key(ks, n->rights_id, sec_key)) {
            set_prog_error(prog, "Missing common ticket/title key for NCA");
            return false;
        }
        Aes128Ctx tk;
        aes128_init(&tk, ks->titlekek[rev]);
        aes128_decrypt_ecb(&tk, sec_key, 16);
        zero_volatile(&tk, sizeof(tk));
    } else {
        if (n->key_area >= 3 || !ks->has_kak[n->key_area][rev]) {
            set_prog_error(prog, "prod.keys missing key_area_key for area %u rev %02x", n->key_area, rev);
            return false;
        }
        memcpy(sec_key, n->enc_key_area[2], 16);
        Aes128Ctx kk;
        aes128_init(&kk, ks->kak[n->key_area][rev]);
        aes128_decrypt_ecb(&kk, sec_key, 16);
        zero_volatile(&kk, sizeof(kk));
    }

    aes128_init(&n->ctr_ctx, sec_key);
    zero_volatile(sec_key, sizeof(sec_key));
    n->has_ctr_key = true;
    return true;
}

static bool nca_read_section_plain(
    NcaFile* n,
    int sec_idx,
    const KeyStore* ks,
    uint64_t rel_off,
    uint8_t* dst,
    size_t len,
    volatile int* cancel_flag,
    KansoUnpackProgress* prog
) {
    const NcaSectionInfo* s = &n->sections[sec_idx];
    if (!s->valid || rel_off + len > (s->end - s->start)) return false;
    uint64_t abs_off = s->start + rel_off;

    if (n->src.is_ncz) {
        // NCZ stores sections already decrypted!
        return ncz_read_plain(&n->src, abs_off, dst, len, cancel_flag, prog);
    }

    if (!file_read_at(n->src.pkg_file, n->src.entry_off, abs_off, dst, len)) return false;
    if (s->encryption == 1) return true;
    if (s->encryption == 3 || s->encryption == 4) {
        if (!nca_derive_ctr_key(n, ks, prog)) return false;
        aes128_ctr_apply(&n->ctr_ctx, s->upper, abs_off, dst, len);
        return true;
    }
    set_prog_error(prog, "Unsupported section encryption %u", s->encryption);
    return false;
}

/* ---------- Package Holder (.nsp / .nsz) ---------- */

typedef struct {
    FILE* file;
    NcaFile* ncas;
    size_t count;
} Package;

static void package_close(Package* pkg) {
    if (!pkg) return;
    for (size_t i = 0; i < pkg->count; i++) nca_close(&pkg->ncas[i]);
    free(pkg->ncas);
    if (pkg->file) fclose(pkg->file);
    memset(pkg, 0, sizeof(*pkg));
}

static bool package_open(
    Package* pkg,
    const char* path,
    const char* sd_prefix,
    KeyStore* ks,
    const char* tmp_dir,
    int tmp_base_id,
    KansoUnpackProgress* prog
) {
    memset(pkg, 0, sizeof(*pkg));
    char real_path[1024];
    make_sd_path(sd_prefix, path, real_path, sizeof(real_path));
    pkg->file = fopen(real_path, "rb");
    if (!pkg->file) {
        set_prog_error(prog, "Cannot open package: %s", real_path);
        return false;
    }
    if (fseeko(pkg->file, 0, SEEK_END) != 0) {
        package_close(pkg);
        return false;
    }
    off_t sz = ftello(pkg->file);
    if (sz <= 0) {
        package_close(pkg);
        return false;
    }

    PfsEntry* entries = NULL;
    size_t count = 0;
    if (!read_pfs0_entries(pkg->file, 0, (uint64_t)sz, &entries, &count)) {
        set_prog_error(prog, "Invalid PFS0 container in package");
        package_close(pkg);
        return false;
    }

    for (size_t i = 0; i < count; i++) {
        if (ends_with_ci(entries[i].name, ".tik") && entries[i].size >= 0x2C0) {
            uint8_t tik[0x2C0];
            if (file_read_at(pkg->file, 0, entries[i].offset, tik, 0x2C0) && tik[0x281] == 0) {
                ks_add_title_key(ks, tik + 0x2A0, tik + 0x180);
            }
            zero_volatile(tik, sizeof(tik));
        }
    }

    pkg->ncas = (NcaFile*)calloc(count ? count : 1, sizeof(NcaFile));
    for (size_t i = 0; i < count; i++) {
        bool is_nca = ends_with_ci(entries[i].name, ".nca");
        bool is_ncz = ends_with_ci(entries[i].name, ".ncz");
        if (!is_nca && !is_ncz) continue;
        if (!nca_open(
                &pkg->ncas[pkg->count],
                ks,
                pkg->file,
                entries[i].offset,
                entries[i].size,
                is_ncz,
                tmp_dir,
                tmp_base_id + (int)i,
                prog)) {
            free(entries);
            package_close(pkg);
            return false;
        }
        pkg->count++;
    }
    free(entries);
    return true;
}

static NcaFile* package_pick(Package* pkg, uint8_t content_type) {
    NcaFile* best = NULL;
    for (size_t i = 0; i < pkg->count; i++) {
        if (pkg->ncas[i].content_type == content_type) {
            if (!best || pkg->ncas[i].title_id < best->title_id) best = &pkg->ncas[i];
        }
    }
    return best;
}

/* ---------- BKTR (Base + Update Patch Merge) ---------- */

typedef struct {
    uint64_t virt;
    uint64_t phys;
    uint32_t source; // 0 = base, 1 = update
} BktrReloc;

typedef struct {
    uint64_t off;
    bool plain;
    uint8_t upper[8];
} BktrCtrRange;

typedef struct {
    NcaFile* base;
    NcaFile* upd;
    int base_sec;
    int upd_sec;
    const KeyStore* ks;
    BktrReloc* relocs;
    size_t reloc_count;
    uint64_t reloc_end;
    BktrCtrRange* ranges;
    size_t range_count;
    uint64_t range_end;
} BktrView;

static void bktr_close(BktrView* b) {
    if (!b) return;
    free(b->relocs);
    free(b->ranges);
    memset(b, 0, sizeof(*b));
}

static bool bucket_parse_relocs(const uint8_t* tbl, size_t tbl_len, uint32_t expected, BktrReloc** out, size_t* out_n, uint64_t* out_end) {
    if (expected == 0 || tbl_len == 0) {
        *out = (BktrReloc*)calloc(1, sizeof(BktrReloc));
        *out_n = 1;
        (*out)[0] = (BktrReloc){0, 0, 0};
        return true;
    }
    if (tbl_len < 16) return false;
    uint32_t sets = u32le(tbl, 4);
    uint64_t end = u64le(tbl, 8);
    if (sets > (0x4000 - 16) / 8) return false;

    BktrReloc* arr = (BktrReloc*)calloc(expected, sizeof(BktrReloc));
    if (!arr) return false;
    size_t pos = 0;
    for (uint32_t s = 0; s < sets; s++) {
        size_t start = 0x4000ULL * (1 + s);
        if (start + 16 > tbl_len) { free(arr); return false; }
        size_t node_len = tbl_len - start;
        if (node_len > 0x4000) node_len = 0x4000;
        const uint8_t* node = tbl + start;
        uint32_t cnt = u32le(node, 4);
        if ((size_t)cnt * 0x14 + 16 > node_len || pos + cnt > expected) {
            free(arr);
            return false;
        }
        for (uint32_t i = 0; i < cnt; i++) {
            const uint8_t* e = node + 16 + i * 0x14;
            arr[pos].virt = u64le(e, 0);
            arr[pos].phys = u64le(e, 8);
            arr[pos].source = u32le(e, 16);
            pos++;
        }
    }
    if (pos != expected) {
        free(arr);
        return false;
    }
    *out = arr;
    *out_n = pos;
    *out_end = end;
    return true;
}

static bool bucket_parse_ranges(const uint8_t* tbl, size_t tbl_len, uint32_t expected, const uint8_t base_upper[8], BktrCtrRange** out, size_t* out_n, uint64_t* out_end) {
    if (expected == 0 || tbl_len == 0) {
        *out = NULL;
        *out_n = 0;
        *out_end = 0;
        return true;
    }
    if (tbl_len < 16) return false;
    uint32_t sets = u32le(tbl, 4);
    uint64_t end = u64le(tbl, 8);
    if (sets > (0x4000 - 16) / 8) return false;

    BktrCtrRange* arr = (BktrCtrRange*)calloc(expected + 1, sizeof(BktrCtrRange));
    if (!arr) return false;
    size_t pos = 0;
    for (uint32_t s = 0; s < sets; s++) {
        size_t start = 0x4000ULL * (1 + s);
        if (start + 16 > tbl_len) { free(arr); return false; }
        size_t node_len = tbl_len - start;
        if (node_len > 0x4000) node_len = 0x4000;
        const uint8_t* node = tbl + start;
        uint32_t cnt = u32le(node, 4);
        if ((size_t)cnt * 0x10 + 16 > node_len || pos + cnt > expected) {
            free(arr);
            return false;
        }
        for (uint32_t i = 0; i < cnt; i++) {
            const uint8_t* e = node + 16 + i * 0x10;
            arr[pos].off = u64le(e, 0);
            arr[pos].plain = (e[8] == 1);
            memcpy(arr[pos].upper, base_upper, 8);
            u32be_write(arr[pos].upper + 4, u32le(e, 12));
            pos++;
        }
    }
    if (pos != expected) {
        free(arr);
        return false;
    }
    arr[pos].off = end;
    arr[pos].plain = false;
    memcpy(arr[pos].upper, base_upper, 8);
    *out = arr;
    *out_n = pos + 1;
    *out_end = end;
    return true;
}

static bool bktr_open(
    BktrView* b,
    NcaFile* base,
    int base_sec,
    NcaFile* upd,
    int upd_sec,
    const KeyStore* ks,
    volatile int* cancel_flag,
    KansoUnpackProgress* prog
) {
    memset(b, 0, sizeof(*b));
    b->base = base;
    b->base_sec = base_sec;
    b->upd = upd;
    b->upd_sec = upd_sec;
    b->ks = ks;

    const NcaSectionInfo* bs = &base->sections[base_sec];
    const NcaSectionInfo* us = &upd->sections[upd_sec];
    if (!bs->valid || !us->valid) {
        set_prog_error(prog, "Missing RomFS section for BKTR update");
        return false;
    }
    const uint8_t* h = us->raw;
    if (memcmp(h + 0x110, "BKTR", 4) != 0 || memcmp(h + 0x130, "BKTR", 4) != 0) {
        set_prog_error(prog, "Update section missing BKTR headers");
        return false;
    }
    uint64_t ind_off = u64le(h, 0x100), ind_size = u64le(h, 0x108);
    uint64_t ex_off = u64le(h, 0x120), ex_size = u64le(h, 0x128);
    uint32_t ind_cnt = u32le(h, 0x118), ex_cnt = u32le(h, 0x138);
    if (ind_size > (256u << 20) || ex_size > (256u << 20)) {
        set_prog_error(prog, "BKTR tables exceed 256 MiB limit");
        return false;
    }

    b->reloc_end = bs->end - bs->start;
    if (ind_cnt > 0 && ind_size > 0) {
        uint8_t* tbl = (uint8_t*)malloc((size_t)ind_size);
        if (!tbl || !nca_read_section_plain(upd, upd_sec, ks, ind_off, tbl, (size_t)ind_size, cancel_flag, prog)) {
            free(tbl);
            set_prog_error(prog, "Failed reading BKTR relocation table");
            return false;
        }
        bool ok = bucket_parse_relocs(tbl, (size_t)ind_size, ind_cnt, &b->relocs, &b->reloc_count, &b->reloc_end);
        free(tbl);
        if (!ok) {
            set_prog_error(prog, "Corrupt BKTR relocation table");
            bktr_close(b);
            return false;
        }
    } else {
        uint64_t dummy = 0;
        bucket_parse_relocs(NULL, 0, 0, &b->relocs, &b->reloc_count, &dummy);
    }

    if (ex_cnt > 0 && ex_size > 0 && !upd->src.is_ncz) {
        uint8_t* tbl = (uint8_t*)malloc((size_t)ex_size);
        if (!tbl || !nca_read_section_plain(upd, upd_sec, ks, ex_off, tbl, (size_t)ex_size, cancel_flag, prog)) {
            free(tbl);
            set_prog_error(prog, "Failed reading BKTR CTR-Ex table");
            bktr_close(b);
            return false;
        }
        bool ok = bucket_parse_ranges(tbl, (size_t)ex_size, ex_cnt, us->upper, &b->ranges, &b->range_count, &b->range_end);
        free(tbl);
        if (!ok) {
            set_prog_error(prog, "Corrupt BKTR CTR-Ex table");
            bktr_close(b);
            return false;
        }
    }
    return true;
}

static bool bktr_read_patch_range(BktrView* b, uint64_t rel_off, uint8_t* dst, size_t len, volatile int* cancel_flag, KansoUnpackProgress* prog) {
    if (b->upd->src.is_ncz || b->range_count == 0) {
        return nca_read_section_plain(b->upd, b->upd_sec, b->ks, rel_off, dst, len, cancel_flag, prog);
    }
    const NcaSectionInfo* us = &b->upd->sections[b->upd_sec];
    if (!nca_derive_ctr_key(b->upd, b->ks, prog)) return false;

    size_t pos = 0;
    while (pos < len) {
        uint64_t cur = rel_off + pos;
        size_t lo = 0, hi = b->range_count;
        while (lo + 1 < hi) {
            size_t mid = lo + (hi - lo) / 2;
            if (b->ranges[mid].off <= cur) lo = mid;
            else hi = mid;
        }
        uint64_t next_off = (lo + 1 < b->range_count) ? b->ranges[lo + 1].off : (us->end - us->start);
        size_t n = len - pos;
        if (next_off > cur && next_off - cur < n) n = (size_t)(next_off - cur);

        uint64_t abs_off = us->start + cur;
        if (!file_read_at(b->upd->src.pkg_file, b->upd->src.entry_off, abs_off, dst + pos, n)) return false;
        if (!b->ranges[lo].plain && us->encryption != 1) {
            aes128_ctr_apply(&b->upd->ctr_ctx, b->ranges[lo].upper, abs_off, dst + pos, n);
        }
        pos += n;
    }
    return true;
}

static bool bktr_read(BktrView* b, uint64_t virt_off, uint8_t* dst, size_t len, volatile int* cancel_flag, KansoUnpackProgress* prog) {
    size_t pos = 0;
    while (pos < len) {
        uint64_t v = virt_off + pos;
        size_t lo = 0, hi = b->reloc_count;
        while (lo + 1 < hi) {
            size_t mid = lo + (hi - lo) / 2;
            if (b->relocs[mid].virt <= v) lo = mid;
            else hi = mid;
        }
        const BktrReloc* r = &b->relocs[lo];
        uint64_t seg_end = (lo + 1 < b->reloc_count) ? b->relocs[lo + 1].virt : b->reloc_end;
        if (v >= seg_end) return false;
        size_t n = len - pos;
        if (seg_end - v < n) n = (size_t)(seg_end - v);

        uint64_t phys = r->phys + (v - r->virt);
        if (r->source == 0) {
            if (!nca_read_section_plain(b->base, b->base_sec, b->ks, phys, dst + pos, n, cancel_flag, prog)) return false;
        } else {
            if (!bktr_read_patch_range(b, phys, dst + pos, n, cancel_flag, prog)) return false;
        }
        pos += n;
    }
    return true;
}

/* ---------- High-Level Extractors ---------- */

static bool ivfc_data_span(const NcaSectionInfo* s, bool check_physical_bounds, uint64_t* out_off, uint64_t* out_size) {
    if (!s->valid || s->hash_type != 3 || memcmp(s->raw + 8, "IVFC", 4) != 0) return false;
    uint32_t levels = u32le(s->raw, 0x14);
    if (levels < 2 || levels > 7) return false;
    size_t last = 0x18 + 0x18 * (levels - 2);
    *out_off = u64le(s->raw, last);
    *out_size = u64le(s->raw, last + 8);
    if (check_physical_bounds) {
        return *out_off + *out_size <= (s->end - s->start);
    }
    return *out_size > 0;
}

static bool extract_exefs_from_nca(NcaFile* nca, const KeyStore* ks, const char* out_dir, volatile int* cancel_flag, KansoUnpackProgress* prog) {
    if (!nca || !nca->sections[0].valid) {
        set_prog_error(prog, "Program NCA has no ExeFS section");
        return false;
    }
    const NcaSectionInfo* s = &nca->sections[0];
    if (s->hash_type != 2) {
        set_prog_error(prog, "ExeFS section missing hierarchical SHA-256 header");
        return false;
    }
    uint64_t doff = u64le(s->raw, 0x40), dsize = u64le(s->raw, 0x48);
    if (dsize < 16 || dsize > (512u << 20)) {
        set_prog_error(prog, "Invalid ExeFS size");
        return false;
    }
    uint8_t* pfs = (uint8_t*)malloc((size_t)dsize);
    if (!pfs) return false;
    if (!nca_read_section_plain(nca, 0, ks, doff, pfs, (size_t)dsize, cancel_flag, prog)) {
        free(pfs);
        return false;
    }
    if (memcmp(pfs, "PFS0", 4) != 0) {
        free(pfs);
        set_prog_error(prog, "ExeFS does not contain PFS0");
        return false;
    }
    uint64_t count = u32le(pfs, 4);
    uint64_t str_len = u32le(pfs, 8);
    uint64_t hdr_size = 16 + count * 24 + str_len;
    if (hdr_size > dsize) {
        free(pfs);
        set_prog_error(prog, "Corrupt ExeFS PFS0 table");
        return false;
    }

    char exefs_dir[1280];
    snprintf(exefs_dir, sizeof(exefs_dir), "%s/exefs", out_dir);
    if (!mkdir_p(exefs_dir)) {
        free(pfs);
        set_prog_error(prog, "Failed creating exefs directory");
        return false;
    }

    const uint8_t* st = pfs + 16 + count * 24;
    for (size_t i = 0; i < (size_t)count; i++) {
        size_t e = 16 + 24 * i;
        uint64_t off = hdr_size + u64le(pfs, e);
        uint64_t sz = u64le(pfs, e + 8);
        uint32_t noff = u32le(pfs, e + 16);
        if (noff >= str_len || off + sz > dsize) {
            free(pfs);
            set_prog_error(prog, "Corrupt ExeFS file entry");
            return false;
        }
        const char* fname = (const char*)(st + noff);
        if (strstr(fname, "..") || strchr(fname, '/') || strchr(fname, '\\')) continue;
        char dst_path[1536];
        snprintf(dst_path, sizeof(dst_path), "%s/%s", exefs_dir, fname);
        FILE* wf = fopen(dst_path, "wb");
        if (!wf || (sz > 0 && fwrite(pfs + off, 1, (size_t)sz, wf) != sz)) {
            if (wf) fclose(wf);
            set_prog_error(prog, "Failed writing ExeFS file %s", fname);
            free(pfs);
            return false;
        }
        fclose(wf);
    }
    free(pfs);
    return true;
}

static bool extract_control_nacp(NcaFile* ctrl, const KeyStore* ks, const char* out_dir, char* out_title, size_t title_cap, char* out_ver, size_t ver_cap, volatile int* cancel_flag, KansoUnpackProgress* prog) {
    if (!ctrl || !ctrl->sections[0].valid) return true; // optional fallback
    uint64_t ivfc_off = 0, ivfc_size = 0;
    if (!ivfc_data_span(&ctrl->sections[0], true, &ivfc_off, &ivfc_size) || ivfc_size < 0x50 || ivfc_size > (64u << 20)) {
        return true;
    }
    uint8_t* rom = (uint8_t*)malloc((size_t)ivfc_size);
    if (!rom) return true;
    if (!nca_read_section_plain(ctrl, 0, ks, ivfc_off, rom, (size_t)ivfc_size, cancel_flag, prog)) {
        free(rom);
        return true;
    }
    uint64_t hs = u64le(rom, 0);
    if (hs != 0x50) {
        free(rom);
        return true;
    }
    uint64_t dm_off = u64le(rom, 0x18), dm_size = u64le(rom, 0x20);
    uint64_t fm_off = u64le(rom, 0x38), fm_size = u64le(rom, 0x40);
    uint64_t data_off = u64le(rom, 0x48);
    if (dm_off + dm_size > ivfc_size || fm_off + fm_size > ivfc_size || data_off > ivfc_size) {
        free(rom);
        return true;
    }
    const uint8_t* dirs = rom + dm_off;
    const uint8_t* files = rom + fm_off;
    if (dm_size >= 0x18) {
        uint32_t f = u32le(dirs, 12);
        while (f != 0xFFFFFFFFu && (uint64_t)f + 0x20 <= fm_size) {
            uint32_t nlen = u32le(files + f, 0x1C);
            if ((uint64_t)f + 0x20 + nlen <= fm_size) {
                const char* fname = (const char*)(files + f + 0x20);
                uint64_t foff = u64le(files + f, 8), fsz = u64le(files + f, 16);
                if (nlen == 12 && strncmp(fname, "control.nacp", 12) == 0 && data_off + foff + fsz <= ivfc_size) {
                    char path[1280];
                    snprintf(path, sizeof(path), "%s/control.nacp", out_dir);
                    FILE* wf = fopen(path, "wb");
                    if (wf) {
                        fwrite(rom + data_off + foff, 1, (size_t)fsz, wf);
                        fclose(wf);
                    }
                    if (fsz >= 0x3070) {
                        const uint8_t* nacp = rom + data_off + foff;
                        if (nacp[0x3215] == 0) {
                            for (int l = 0; l < 16; l++) {
                                if (nacp[l * 0x300] != '\0') {
                                    int max_ch = (int)(title_cap > 0 ? title_cap - 1 : 0);
                                    snprintf(out_title, title_cap, "%.*s", max_ch, (const char*)(nacp + l * 0x300));
                                    break;
                                }
                            }
                        }
                        if (nacp[0x3060] != '\0') {
                            snprintf(out_ver, ver_cap, "%.15s", (const char*)(nacp + 0x3060));
                        }
                    }
                } else if (nlen >= 5 && strncmp(fname, "icon_", 5) == 0 && data_off + foff + fsz <= ivfc_size) {
                    char path[1280];
                    snprintf(path, sizeof(path), "%s/icon.jpg", out_dir);
                    struct stat st;
                    if (stat(path, &st) != 0) {
                        FILE* wf = fopen(path, "wb");
                        if (wf) {
                            fwrite(rom + data_off + foff, 1, (size_t)fsz, wf);
                            fclose(wf);
                        }
                    }
                }
            }
            f = u32le(files + f, 4);
        }
    }
    free(rom);
    return true;
}

// Fast single-pass solid NCZ extractor when no BKTR update is present and sections are contiguous:
// Streams Zstd directly into ExeFS buffer (section 0) and writes section 1 IVFC RomFS to romfs.bin!
static bool try_solid_ncz_direct_extract(
    NcaFile* nca,
    const char* out_dir,
    KansoUnpackProgress* prog,
    volatile int* cancel_flag,
    bool* out_handled
) {
    *out_handled = false;
    if (!nca || !nca->src.is_ncz || nca->src.is_block) return true;
    // Only fast-path when sections are contiguous (sum == virtual_size - 0x4000)
    if (nca->src.solid_stream_sum != (nca->src.virtual_size - 0x4000)) return true;
    if (!nca->sections[0].valid || !nca->sections[1].valid) return true;

    const NcaSectionInfo* s0 = &nca->sections[0];
    const NcaSectionInfo* s1 = &nca->sections[1];
    if (s0->hash_type != 2) return true;
    uint64_t ex_doff = u64le(s0->raw, 0x40), ex_dsize = u64le(s0->raw, 0x48);
    uint64_t ivfc_off = 0, ivfc_size = 0;
    if (!ivfc_data_span(s1, true, &ivfc_off, &ivfc_size)) return true;
    if (ex_dsize < 16 || ex_dsize > (128u << 20)) return true;

    uint64_t ex_abs_start = s0->start + ex_doff;
    uint64_t ex_abs_end = ex_abs_start + ex_dsize;
    uint64_t rom_abs_start = s1->start + ivfc_off;
    uint64_t rom_abs_end = rom_abs_start + ivfc_size;

    uint8_t* exefs_buf = (uint8_t*)malloc((size_t)ex_dsize);
    if (!exefs_buf) return true;

    char rom_path[1280];
    snprintf(rom_path, sizeof(rom_path), "%s/romfs.bin", out_dir);
    FILE* rom_f = fopen(rom_path, "wb");
    if (!rom_f) {
        free(exefs_buf);
        set_prog_error(prog, "Failed creating romfs.bin");
        return false;
    }
    setvbuf(rom_f, NULL, _IOFBF, 512 * 1024);

    ZSTD_DStream* zs = ZSTD_createDStream();
    size_t in_cap = 256 * 1024;
    size_t out_cap = 1024 * 1024;
    uint8_t* in_buf = (uint8_t*)malloc(in_cap);
    uint8_t* out_buf = (uint8_t*)malloc(out_cap);
    if (!zs || !in_buf || !out_buf) {
        if (zs) ZSTD_freeDStream(zs);
        free(in_buf);
        free(out_buf);
        fclose(rom_f);
        free(exefs_buf);
        return true;
    }
    ZSTD_initDStream(zs);

    *out_handled = true;
    prog->bytes_total = ivfc_size + ex_dsize;
    prog->bytes_done = 0;
    set_prog_phase(prog, "Streaming NSZ (ExeFS + RomFS)");

    uint64_t in_pos = nca->src.solid_at;
    uint64_t in_end = nca->src.entry_size;
    uint64_t abs_cur = 0x4000;
    bool ok = true;

    while (in_pos < in_end) {
        if (cancel_flag && *cancel_flag) { ok = false; break; }
        size_t to_read = (in_end - in_pos < in_cap) ? (size_t)(in_end - in_pos) : in_cap;
        if (!file_read_at(nca->src.pkg_file, nca->src.entry_off, in_pos, in_buf, to_read)) {
            ok = false;
            set_prog_error(prog, "Read error during NSZ stream");
            break;
        }
        in_pos += to_read;
        ZSTD_inBuffer zi = { in_buf, to_read, 0 };
        while (zi.pos < zi.size) {
            if (cancel_flag && *cancel_flag) { ok = false; break; }
            ZSTD_outBuffer zo = { out_buf, out_cap, 0 };
            size_t ret = ZSTD_decompressStream(zs, &zo, &zi);
            if (ZSTD_isError(ret)) {
                ok = false;
                set_prog_error(prog, "Zstd decompress error in solid NSZ");
                break;
            }
            if (zo.pos > 0) {
                uint64_t chunk_start = abs_cur;
                uint64_t chunk_end = abs_cur + zo.pos;

                if (chunk_start < ex_abs_end && chunk_end > ex_abs_start) {
                    uint64_t a = chunk_start > ex_abs_start ? chunk_start : ex_abs_start;
                    uint64_t b = chunk_end < ex_abs_end ? chunk_end : ex_abs_end;
                    memcpy(exefs_buf + (a - ex_abs_start), out_buf + (a - chunk_start), (size_t)(b - a));
                    prog->bytes_done += (b - a);
                }
                if (chunk_start < rom_abs_end && chunk_end > rom_abs_start) {
                    uint64_t a = chunk_start > rom_abs_start ? chunk_start : rom_abs_start;
                    uint64_t b = chunk_end < rom_abs_end ? chunk_end : rom_abs_end;
                    size_t wn = (size_t)(b - a);
                    if (fwrite(out_buf + (a - chunk_start), 1, wn, rom_f) != wn) {
                        ok = false;
                        set_prog_error(prog, "Write error on romfs.bin (SD full?)");
                        break;
                    }
                    prog->bytes_done += wn;
                }
                abs_cur = chunk_end;
            }
            if (ret == 0 || abs_cur >= rom_abs_end) goto stream_finished;
        }
        if (!ok) break;
    }

stream_finished:
    fclose(rom_f);
    free(in_buf);
    free(out_buf);
    ZSTD_freeDStream(zs);

    if (ok) {
        // Write ExeFS files from captured buffer
        if (memcmp(exefs_buf, "PFS0", 4) != 0) {
            set_prog_error(prog, "Streamed ExeFS invalid PFS0");
            ok = false;
        } else {
            uint64_t count = u32le(exefs_buf, 4);
            uint64_t str_len = u32le(exefs_buf, 8);
            uint64_t hdr_size = 16 + count * 24 + str_len;
            char exefs_dir[1280];
            snprintf(exefs_dir, sizeof(exefs_dir), "%s/exefs", out_dir);
            if (hdr_size > ex_dsize || !mkdir_p(exefs_dir)) {
                set_prog_error(prog, "Invalid streamed ExeFS header");
                ok = false;
            } else {
                const uint8_t* st = exefs_buf + 16 + count * 24;
                for (size_t i = 0; i < (size_t)count; i++) {
                    size_t e = 16 + 24 * i;
                    uint64_t foff = hdr_size + u64le(exefs_buf, e);
                    uint64_t fsz = u64le(exefs_buf, e + 8);
                    uint32_t noff = u32le(exefs_buf, e + 16);
                    if (noff >= str_len || foff + fsz > ex_dsize) { ok = false; break; }
                    const char* fname = (const char*)(st + noff);
                    if (strstr(fname, "..") || strchr(fname, '/') || strchr(fname, '\\')) continue;
                    char dst_path[1536];
                    snprintf(dst_path, sizeof(dst_path), "%s/%s", exefs_dir, fname);
                    FILE* wf = fopen(dst_path, "wb");
                    if (!wf || (fsz > 0 && fwrite(exefs_buf + foff, 1, (size_t)fsz, wf) != fsz)) {
                        if (wf) fclose(wf);
                        ok = false;
                        break;
                    }
                    fclose(wf);
                }
            }
        }
    }

    free(exefs_buf);
    return ok;
}

static bool extract_romfs_to_file(
    NcaFile* base_prog,
    NcaFile* upd_prog,
    const KeyStore* ks,
    const char* out_dir,
    KansoUnpackProgress* prog,
    volatile int* cancel_flag
) {
    char rom_path[1280];
    snprintf(rom_path, sizeof(rom_path), "%s/romfs.bin", out_dir);

    if (upd_prog && upd_prog->sections[1].valid && upd_prog->sections[1].encryption == 4) {
        uint64_t ivfc_off = 0, ivfc_size = 0;
        if (!ivfc_data_span(&upd_prog->sections[1], false, &ivfc_off, &ivfc_size)) {
            set_prog_error(prog, "Update RomFS missing IVFC tree");
            return false;
        }
        BktrView bktr;
        set_prog_phase(prog, "Preparing Base + Update merge");
        if (!bktr_open(&bktr, base_prog, 1, upd_prog, 1, ks, cancel_flag, prog)) return false;
        if (ivfc_off + ivfc_size > bktr.reloc_end) {
            bktr_close(&bktr);
            set_prog_error(prog, "Update IVFC range exceeds BKTR size");
            return false;
        }

        FILE* wf = fopen(rom_path, "wb");
        size_t chunk_cap = 1024 * 1024;
        uint8_t* buf = (uint8_t*)malloc(chunk_cap);
        if (!wf || !buf) {
            if (wf) fclose(wf);
            free(buf);
            bktr_close(&bktr);
            set_prog_error(prog, "Cannot create romfs.bin");
            return false;
        }
        setvbuf(wf, NULL, _IOFBF, 512 * 1024);

        prog->bytes_total = ivfc_size;
        prog->bytes_done = 0;
        set_prog_phase(prog, "Extracting RomFS + Update (BKTR)");
        bool ok = true;
        uint64_t off = 0;
        while (off < ivfc_size) {
            if (cancel_flag && *cancel_flag) { ok = false; break; }
            size_t n = (ivfc_size - off < chunk_cap) ? (size_t)(ivfc_size - off) : chunk_cap;
            if (!bktr_read(&bktr, ivfc_off + off, buf, n, cancel_flag, prog)) {
                ok = false;
                if (!prog->error[0]) set_prog_error(prog, "Failed reading merged BKTR RomFS");
                break;
            }
            if (fwrite(buf, 1, n, wf) != n) {
                ok = false;
                set_prog_error(prog, "Write failed on romfs.bin (SD full?)");
                break;
            }
            off += n;
            prog->bytes_done = off;
        }
        fclose(wf);
        free(buf);
        bktr_close(&bktr);
        return ok;
    }

    if (!base_prog->sections[1].valid) return true; // code-only title
    uint64_t ivfc_off = 0, ivfc_size = 0;
    if (!ivfc_data_span(&base_prog->sections[1], true, &ivfc_off, &ivfc_size)) {
        set_prog_error(prog, "Base RomFS missing IVFC tree");
        return false;
    }

    FILE* wf = fopen(rom_path, "wb");
    size_t chunk_cap = 1024 * 1024;
    uint8_t* buf = (uint8_t*)malloc(chunk_cap);
    if (!wf || !buf) {
        if (wf) fclose(wf);
        free(buf);
        set_prog_error(prog, "Cannot create romfs.bin");
        return false;
    }
    setvbuf(wf, NULL, _IOFBF, 512 * 1024);

    prog->bytes_total = ivfc_size;
    prog->bytes_done = 0;
    set_prog_phase(prog, "Extracting RomFS");
    bool ok = true;
    uint64_t off = 0;
    while (off < ivfc_size) {
        if (cancel_flag && *cancel_flag) { ok = false; break; }
        size_t n = (ivfc_size - off < chunk_cap) ? (size_t)(ivfc_size - off) : chunk_cap;
        if (!nca_read_section_plain(base_prog, 1, ks, ivfc_off + off, buf, n, cancel_flag, prog)) {
            ok = false;
            if (!prog->error[0]) set_prog_error(prog, "Failed decrypting RomFS");
            break;
        }
        if (fwrite(buf, 1, n, wf) != n) {
            ok = false;
            set_prog_error(prog, "Write failed on romfs.bin (SD full?)");
            break;
        }
        off += n;
        prog->bytes_done = off;
    }
    fclose(wf);
    free(buf);
    return ok;
}

/* ---------- Public Entrypoint ---------- */

int kanso_unpack_run(
    const char* base_path,
    const char* update_path,
    const char* out_dir,
    const char* keys_override,
    const char* sd_prefix,
    KansoUnpackProgress* prog,
    volatile int* cancel_flag
) {
    if (!base_path || !out_dir) {
        set_prog_error(prog, "Missing package or output directory");
        if (prog) prog->state = KANSO_UNPACK_FAILED;
        return KANSO_UNPACK_FAILED;
    }

    char real_out[1024];
    make_sd_path(sd_prefix, out_dir, real_out, sizeof(real_out));
    if (prog) {
        prog->state = KANSO_UNPACK_RUNNING;
        prog->bytes_done = 0;
        prog->bytes_total = 0;
        prog->error[0] = '\0';
        snprintf(prog->out_dir, sizeof(prog->out_dir), "%s", out_dir);
    }

    set_prog_phase(prog, "Loading prod.keys");
    KeyStore ks;
    if (!load_prod_keys(keys_override, sd_prefix, &ks, prog)) {
        zero_volatile(&ks, sizeof(ks));
        if (prog) prog->state = KANSO_UNPACK_FAILED;
        return KANSO_UNPACK_FAILED;
    }

    if (!mkdir_p(real_out)) {
        zero_volatile(&ks, sizeof(ks));
        set_prog_error(prog, "Cannot create output directory %s", real_out);
        if (prog) prog->state = KANSO_UNPACK_FAILED;
        return KANSO_UNPACK_FAILED;
    }

    Package base_pkg = {0}, upd_pkg = {0};
    set_prog_phase(prog, "Opening base package");
    if (!package_open(&base_pkg, base_path, sd_prefix, &ks, real_out, 100, prog)) {
        zero_volatile(&ks, sizeof(ks));
        if (prog) prog->state = KANSO_UNPACK_FAILED;
        return KANSO_UNPACK_FAILED;
    }

    bool has_upd = (update_path && update_path[0] != '\0');
    if (has_upd) {
        set_prog_phase(prog, "Opening update package");
        if (!package_open(&upd_pkg, update_path, sd_prefix, &ks, real_out, 200, prog)) {
            package_close(&base_pkg);
            zero_volatile(&ks, sizeof(ks));
            if (prog) prog->state = KANSO_UNPACK_FAILED;
            return KANSO_UNPACK_FAILED;
        }
    }

    NcaFile* base_prog = package_pick(&base_pkg, 0);
    if (!base_prog) {
        package_close(&base_pkg);
        package_close(&upd_pkg);
        zero_volatile(&ks, sizeof(ks));
        set_prog_error(prog, "No Program NCA found inside package");
        if (prog) prog->state = KANSO_UNPACK_FAILED;
        return KANSO_UNPACK_FAILED;
    }
    NcaFile* upd_prog = has_upd ? package_pick(&upd_pkg, 0) : NULL;

    bool ok = true;
    bool streamed_direct = false;
    if (!has_upd && base_prog->src.is_ncz && !base_prog->src.is_block) {
        ok = try_solid_ncz_direct_extract(base_prog, real_out, prog, cancel_flag, &streamed_direct);
    }

    if (ok && !streamed_direct) {
        set_prog_phase(prog, "Extracting ExeFS");
        NcaFile* exefs_src = (upd_prog && upd_prog->sections[0].valid) ? upd_prog : base_prog;
        ok = extract_exefs_from_nca(exefs_src, &ks, real_out, cancel_flag, prog);
        if (ok && !(cancel_flag && *cancel_flag)) {
            ok = extract_romfs_to_file(base_prog, upd_prog, &ks, real_out, prog, cancel_flag);
        }
    }

    char title_buf[256] = {0};
    char ver_buf[32] = {0};
    if (ok && !(cancel_flag && *cancel_flag)) {
        set_prog_phase(prog, "Extracting metadata");
        NcaFile* ctrl = has_upd ? package_pick(&upd_pkg, 2) : NULL;
        if (!ctrl) ctrl = package_pick(&base_pkg, 2);
        extract_control_nacp(ctrl, &ks, real_out, title_buf, sizeof(title_buf), ver_buf, sizeof(ver_buf), cancel_flag, prog);

        char info_path[1280];
        snprintf(info_path, sizeof(info_path), "%s/info.txt", real_out);
        FILE* inf = fopen(info_path, "wb");
        if (!inf) {
            set_prog_error(prog, "Failed writing info.txt");
            ok = false;
        } else {
            fprintf(inf, "title_id=%016llx\n", (unsigned long long)base_prog->title_id);
            if (title_buf[0]) fprintf(inf, "title=%s\n", title_buf);
            if (ver_buf[0]) fprintf(inf, "version=%s\n", ver_buf);
            fprintf(inf, "kind=1\n");
            fclose(inf);
        }
    }

    package_close(&base_pkg);
    package_close(&upd_pkg);
    zero_volatile(&ks, sizeof(ks));

    if (cancel_flag && *cancel_flag) {
        // Rollback incomplete output cleanly
        char tmp_p[1280];
        snprintf(tmp_p, sizeof(tmp_p), "%s/info.txt", real_out); unlink(tmp_p);
        snprintf(tmp_p, sizeof(tmp_p), "%s/romfs.bin", real_out); unlink(tmp_p);
        snprintf(tmp_p, sizeof(tmp_p), "%s/exefs", real_out); rm_rf(tmp_p);
        set_prog_phase(prog, "Cancelled");
        if (prog) prog->state = KANSO_UNPACK_CANCELLED;
        return KANSO_UNPACK_CANCELLED;
    }

    if (!ok) {
        char tmp_p[1280];
        snprintf(tmp_p, sizeof(tmp_p), "%s/info.txt", real_out); unlink(tmp_p);
        snprintf(tmp_p, sizeof(tmp_p), "%s/romfs.bin", real_out); unlink(tmp_p);
        snprintf(tmp_p, sizeof(tmp_p), "%s/exefs", real_out); rm_rf(tmp_p);
        if (prog) prog->state = KANSO_UNPACK_FAILED;
        return KANSO_UNPACK_FAILED;
    }

    set_prog_phase(prog, "Complete");
    if (prog) prog->state = KANSO_UNPACK_DONE;
    return KANSO_UNPACK_DONE;
}
