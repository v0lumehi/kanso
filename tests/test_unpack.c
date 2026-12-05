#define _DARWIN_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#include "kanso_unpack.h"

#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
#include <zstd.h>

static void w_u32le(uint8_t* p, uint32_t v) {
    p[0] = (uint8_t)v;
    p[1] = (uint8_t)(v >> 8);
    p[2] = (uint8_t)(v >> 16);
    p[3] = (uint8_t)(v >> 24);
}

static void w_u64le(uint8_t* p, uint64_t v) {
    w_u32le(p, (uint32_t)v);
    w_u32le(p + 4, (uint32_t)(v >> 32));
}

// Inverse XTS for creating synthetic test NCAs
static void xts_encrypt_nintendo(const uint8_t hk[32], uint8_t* data, size_t len, size_t sector_size, uint64_t first_sector) {
    uint64_t sec_idx = first_sector;
    for (size_t s_off = 0; s_off < len; s_off += sector_size, sec_idx++) {
        size_t s_len = len - s_off;
        if (s_len > sector_size) s_len = sector_size;
        uint8_t tweak[16];
        memset(tweak, 0, 8);
        for (int i = 0; i < 8; i++) tweak[8 + i] = (uint8_t)(sec_idx >> (56 - i * 8));
        kanso_test_aes128_encrypt_block(hk + 16, tweak);
        for (size_t b = 0; b + 16 <= s_len; b += 16) {
            uint8_t* blk = data + s_off + b;
            for (int j = 0; j < 16; j++) blk[j] ^= tweak[j];
            kanso_test_aes128_encrypt_block(hk, blk);
            for (int j = 0; j < 16; j++) blk[j] ^= tweak[j];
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

typedef struct {
    const char* name;
    const uint8_t* data;
    size_t len;
} MemPfsItem;

static uint8_t* build_pfs0(const MemPfsItem* items, size_t count, size_t* out_len) {
    size_t str_len = 0;
    size_t data_len = 0;
    for (size_t i = 0; i < count; i++) {
        str_len += strlen(items[i].name) + 1;
        data_len += items[i].len;
    }
    size_t hdr_len = 16 + count * 24 + str_len;
    // align header to 16 bytes cleanly
    size_t pad = (16 - (hdr_len % 16)) % 16;
    hdr_len += pad;
    str_len += pad;
    *out_len = hdr_len + data_len;
    uint8_t* buf = (uint8_t*)calloc(1, *out_len);
    memcpy(buf, "PFS0", 4);
    w_u32le(buf + 4, (uint32_t)count);
    w_u32le(buf + 8, (uint32_t)str_len);
    size_t cur_str = 0;
    size_t cur_data = 0;
    for (size_t i = 0; i < count; i++) {
        size_t e = 16 + 24 * i;
        w_u64le(buf + e, cur_data);
        w_u64le(buf + e + 8, items[i].len);
        w_u32le(buf + e + 16, (uint32_t)cur_str);
        size_t nl = strlen(items[i].name) + 1;
        memcpy(buf + 16 + count * 24 + cur_str, items[i].name, nl);
        cur_str += nl;
        memcpy(buf + hdr_len + cur_data, items[i].data, items[i].len);
        cur_data += items[i].len;
    }
    return buf;
}

static void build_tiny_romfs(const char* fname, const uint8_t* fdata, size_t flen, uint8_t** out_buf, size_t* out_len) {
    size_t nl = strlen(fname);
    size_t fm_entry = 0x20 + nl;
    size_t dm_off = 0x50;
    size_t dm_size = 0x18;
    size_t fm_off = dm_off + dm_size;
    size_t fm_size = fm_entry;
    size_t data_off = (fm_off + fm_size + 15) & ~15ULL;
    *out_len = data_off + flen;
    uint8_t* r = (uint8_t*)calloc(1, *out_len);
    w_u64le(r, 0x50);
    w_u64le(r + 0x18, dm_off);
    w_u64le(r + 0x20, dm_size);
    w_u64le(r + 0x38, fm_off);
    w_u64le(r + 0x40, fm_size);
    w_u64le(r + 0x48, data_off);

    // root dir
    w_u32le(r + dm_off + 8, 0xFFFFFFFFu);
    w_u32le(r + dm_off + 12, 0);
    // file entry 0
    w_u32le(r + fm_off + 4, 0xFFFFFFFFu);
    w_u64le(r + fm_off + 8, 0);
    w_u64le(r + fm_off + 16, flen);
    w_u32le(r + fm_off + 0x1C, (uint32_t)nl);
    memcpy(r + fm_off + 0x20, fname, nl);
    memcpy(r + data_off, fdata, flen);
    *out_buf = r;
}

static void test_aes_vectors(void) {
    // FIPS-197 Appendix B
    const uint8_t key[16] = {0x2b,0x7e,0x15,0x16,0x28,0xae,0xd2,0xa6,0xab,0xf7,0x15,0x88,0x09,0xcf,0x4f,0x3c};
    const uint8_t pt[16]  = {0x32,0x43,0xf6,0xa8,0x88,0x5a,0x30,0x8d,0x31,0x31,0x98,0xa2,0xe0,0x37,0x07,0x34};
    const uint8_t exp[16] = {0x39,0x25,0x84,0x1d,0x02,0xdc,0x09,0xfb,0xdc,0x11,0x85,0x97,0x19,0x6a,0x0b,0x32};
    uint8_t blk[16];
    memcpy(blk, pt, 16);
    kanso_test_aes128_encrypt_block(key, blk);
    assert(memcmp(blk, exp, 16) == 0);
    kanso_test_aes128_decrypt_block(key, blk);
    assert(memcmp(blk, pt, 16) == 0);

    // XTS round-trip across 3 sectors (0x600 bytes)
    uint8_t hk[32];
    for (int i = 0; i < 32; i++) hk[i] = (uint8_t)(0xA0 + i);
    uint8_t xbuf[0x600], orig[0x600];
    for (size_t i = 0; i < sizeof(orig); i++) orig[i] = (uint8_t)(i * 7 + 3);
    memcpy(xbuf, orig, sizeof(orig));
    xts_encrypt_nintendo(hk, xbuf, sizeof(xbuf), 0x200, 0);
    assert(memcmp(xbuf, orig, sizeof(orig)) != 0);
    kanso_test_xts_decrypt(hk, xbuf, sizeof(xbuf), 0x200, 0);
    assert(memcmp(xbuf, orig, sizeof(orig)) == 0);

    // Unaligned multi-block CTR round-trip (exercise both NEON 64B fast path & tail)
    uint8_t cbuf[512], corig[512];
    const uint8_t upper[8] = {1,2,3,4,5,6,7,8};
    for (size_t i = 0; i < sizeof(corig); i++) corig[i] = (uint8_t)(i ^ 0x5A);
    memcpy(cbuf, corig, sizeof(corig));
    kanso_test_aes128_ctr(key, upper, 0x4005, cbuf, sizeof(cbuf));
    assert(memcmp(cbuf, corig, sizeof(corig)) != 0);
    kanso_test_aes128_ctr(key, upper, 0x4005, cbuf, sizeof(cbuf));
    assert(memcmp(cbuf, corig, sizeof(corig)) == 0);
    printf("PASS: test_aes_vectors\n");
}

static const uint8_t TEST_HK[32] = {
    0x10,0x11,0x12,0x13,0x14,0x15,0x16,0x17,0x18,0x19,0x1a,0x1b,0x1c,0x1d,0x1e,0x1f,
    0x20,0x21,0x22,0x23,0x24,0x25,0x26,0x27,0x28,0x29,0x2a,0x2b,0x2c,0x2d,0x2e,0x2f
};
static const uint8_t TEST_TK_KEK[16] = {0x30,0x31,0x32,0x33,0x34,0x35,0x36,0x37,0x38,0x39,0x3a,0x3b,0x3c,0x3d,0x3e,0x3f};
static const uint8_t TEST_KAK[16]    = {0x40,0x41,0x42,0x43,0x44,0x45,0x46,0x47,0x48,0x49,0x4a,0x4b,0x4c,0x4d,0x4e,0x4f};
static const uint8_t TEST_CTR_KEY[16]= {0x55,0x66,0x77,0x88,0x99,0xaa,0xbb,0xcc,0xdd,0xee,0xff,0x00,0x11,0x22,0x33,0x44};

static uint8_t* make_program_nca(
    uint64_t tid,
    const uint8_t* exefs_main, size_t exefs_main_len,
    const uint8_t* romfs_bytes, size_t romfs_len,
    const uint8_t rights_id[16], // NULL -> use KAK
    size_t* out_len
) {
    const uint8_t npdm[4] = {'M','E','T','A'};
    MemPfsItem ex_items[2] = {
        {"main", exefs_main, exefs_main_len},
        {"main.npdm", npdm, sizeof(npdm)},
    };
    size_t pfs_len = 0;
    uint8_t* pfs = build_pfs0(ex_items, 2, &pfs_len);

    size_t sec0_start = 0x4000;
    size_t sec0_len = ((pfs_len + 0x1FF) / 0x200) * 0x200;
    size_t sec1_start = sec0_start + sec0_len;
    size_t sec1_len = ((romfs_len + 0x1FF) / 0x200) * 0x200;
    *out_len = sec1_start + sec1_len;
    uint8_t* nca = (uint8_t*)calloc(1, *out_len);

    memcpy(nca + 0x200, "NCA3", 4);
    nca[0x205] = 0; // Program
    nca[0x206] = 1; // key_gen -> rev 0
    nca[0x207] = 0; // app area
    w_u64le(nca + 0x210, tid);

    uint8_t enc_key[16];
    memcpy(enc_key, TEST_CTR_KEY, 16);
    if (rights_id) {
        memcpy(nca + 0x230, rights_id, 16);
    } else {
        kanso_test_aes128_encrypt_block(TEST_KAK, enc_key);
        memcpy(nca + 0x320, enc_key, 16);
    }

    w_u32le(nca + 0x240, (uint32_t)(sec0_start / 0x200));
    w_u32le(nca + 0x244, (uint32_t)((sec0_start + sec0_len) / 0x200));
    w_u32le(nca + 0x250, (uint32_t)(sec1_start / 0x200));
    w_u32le(nca + 0x254, (uint32_t)((sec1_start + sec1_len) / 0x200));

    // FsHeader[0]: PFS0 (hash_type=2), CTR (encryption=3)
    uint8_t* fs0 = nca + 0x400;
    fs0[2] = 1; fs0[3] = 2; fs0[4] = 3;
    w_u64le(fs0 + 0x40, 0);
    w_u64le(fs0 + 0x48, pfs_len);
    w_u64le(fs0 + 0x140, 0x0001000000000001ULL);

    // FsHeader[1]: RomFS (hash_type=3, IVFC), CTR (encryption=3)
    uint8_t* fs1 = nca + 0x600;
    fs1[2] = 0; fs1[3] = 3; fs1[4] = 3;
    memcpy(fs1 + 8, "IVFC", 4);
    w_u32le(fs1 + 0x14, 2); // 2 levels -> level 0 at 0x18
    w_u64le(fs1 + 0x18, 0);
    w_u64le(fs1 + 0x20, romfs_len);
    w_u64le(fs1 + 0x140, 0x0001000000000002ULL);

    uint8_t upper0[8], upper1[8];
    for (int i = 0; i < 8; i++) {
        upper0[i] = fs0[0x147 - i];
        upper1[i] = fs1[0x147 - i];
    }
    memcpy(nca + sec0_start, pfs, pfs_len);
    memcpy(nca + sec1_start, romfs_bytes, romfs_len);
    kanso_test_aes128_ctr(TEST_CTR_KEY, upper0, sec0_start, nca + sec0_start, sec0_len);
    kanso_test_aes128_ctr(TEST_CTR_KEY, upper1, sec1_start, nca + sec1_start, sec1_len);
    xts_encrypt_nintendo(TEST_HK, nca, 0xC00, 0x200, 0);
    free(pfs);
    return nca;
}

static uint8_t* make_control_nca(uint64_t tid, const char* title, const char* ver, size_t* out_len) {
    uint8_t* nacp = (uint8_t*)calloc(1, 0x4000);
    snprintf((char*)nacp, 0x200, "%s", title);
    snprintf((char*)(nacp + 0x3060), 0x10, "%s", ver);
    uint8_t* rom = NULL;
    size_t rom_len = 0;
    build_tiny_romfs("control.nacp", nacp, 0x4000, &rom, &rom_len);
    free(nacp);

    size_t sec0_start = 0x4000;
    size_t sec0_len = ((rom_len + 0x1FF) / 0x200) * 0x200;
    *out_len = sec0_start + sec0_len;
    uint8_t* nca = (uint8_t*)calloc(1, *out_len);
    memcpy(nca + 0x200, "NCA3", 4);
    nca[0x205] = 2; // Control
    nca[0x206] = 1;
    w_u64le(nca + 0x210, tid);

    uint8_t enc_key[16];
    memcpy(enc_key, TEST_CTR_KEY, 16);
    kanso_test_aes128_encrypt_block(TEST_KAK, enc_key);
    memcpy(nca + 0x320, enc_key, 16);

    w_u32le(nca + 0x240, (uint32_t)(sec0_start / 0x200));
    w_u32le(nca + 0x244, (uint32_t)((sec0_start + sec0_len) / 0x200));

    uint8_t* fs0 = nca + 0x400;
    fs0[2] = 0; fs0[3] = 3; fs0[4] = 3;
    memcpy(fs0 + 8, "IVFC", 4);
    w_u32le(fs0 + 0x14, 2);
    w_u64le(fs0 + 0x18, 0);
    w_u64le(fs0 + 0x20, rom_len);
    w_u64le(fs0 + 0x140, 0x0002000000000001ULL);
    uint8_t upper0[8];
    for (int i = 0; i < 8; i++) upper0[i] = fs0[0x147 - i];

    memcpy(nca + sec0_start, rom, rom_len);
    kanso_test_aes128_ctr(TEST_CTR_KEY, upper0, sec0_start, nca + sec0_start, sec0_len);
    xts_encrypt_nintendo(TEST_HK, nca, 0xC00, 0x200, 0);
    free(rom);
    return nca;
}

static uint8_t* nca_to_ncz(const uint8_t* nca, size_t nca_len, bool block_mode, size_t* out_len) {
    // Decrypt section payloads cleanly (matching nsz spec) using known sec0/sec1 layout
    uint8_t hdr[0xC00];
    memcpy(hdr, nca, 0xC00);
    kanso_test_xts_decrypt(TEST_HK, hdr, 0xC00, 0x200, 0);
    uint32_t s0s = ((uint32_t)hdr[0x240] | ((uint32_t)hdr[0x241]<<8) | ((uint32_t)hdr[0x242]<<16) | ((uint32_t)hdr[0x243]<<24)) * 0x200;
    uint32_t s0e = ((uint32_t)hdr[0x244] | ((uint32_t)hdr[0x245]<<8) | ((uint32_t)hdr[0x246]<<16) | ((uint32_t)hdr[0x247]<<24)) * 0x200;
    uint32_t s1s = ((uint32_t)hdr[0x250] | ((uint32_t)hdr[0x251]<<8) | ((uint32_t)hdr[0x252]<<16) | ((uint32_t)hdr[0x253]<<24)) * 0x200;
    uint32_t s1e = ((uint32_t)hdr[0x254] | ((uint32_t)hdr[0x255]<<8) | ((uint32_t)hdr[0x256]<<16) | ((uint32_t)hdr[0x257]<<24)) * 0x200;

    uint8_t* body_plain = (uint8_t*)malloc(nca_len - 0x4000);
    memcpy(body_plain, nca + 0x4000, nca_len - 0x4000);
    uint8_t u0[8], u1[8];
    for (int i = 0; i < 8; i++) {
        u0[i] = hdr[0x400 + 0x147 - i];
        u1[i] = hdr[0x600 + 0x147 - i];
    }
    kanso_test_aes128_ctr(TEST_CTR_KEY, u0, s0s, body_plain + (s0s - 0x4000), s0e - s0s);
    kanso_test_aes128_ctr(TEST_CTR_KEY, u1, s1s, body_plain + (s1s - 0x4000), s1e - s1s);

    size_t body_len = nca_len - 0x4000;
    size_t max_z = ZSTD_compressBound(body_len);
    uint8_t* out = (uint8_t*)calloc(1, 0x4000 + 16 + 2 * 0x40 + 64 + max_z);
    memcpy(out, nca, 0x4000);
    size_t p = 0x4000;
    memcpy(out + p, "NCZSECTN", 8);
    w_u64le(out + p + 8, 2);
    p += 16;
    w_u64le(out + p, s0s); w_u64le(out + p + 8, s0e - s0s); w_u64le(out + p + 16, 3);
    p += 0x40;
    w_u64le(out + p, s1s); w_u64le(out + p + 8, s1e - s1s); w_u64le(out + p + 16, 3);
    p += 0x40;

    if (block_mode) {
        size_t cz = ZSTD_compress(out + p + 28, max_z, body_plain, body_len, 1);
        assert(!ZSTD_isError(cz));
        memcpy(out + p, "NCZBLOCK", 8);
        out[p + 8] = 2; out[p + 9] = 1; out[p + 11] = 20; // 1 MiB block -> 1 block here
        w_u32le(out + p + 12, 1);
        w_u64le(out + p + 16, body_len);
        w_u32le(out + p + 24, (uint32_t)cz);
        *out_len = p + 28 + cz;
    } else {
        size_t cz = ZSTD_compress(out + p, max_z, body_plain, body_len, 1);
        assert(!ZSTD_isError(cz));
        *out_len = p + cz;
    }
    free(body_plain);
    return out;
}

static void write_test_keys(const char* path) {
    FILE* f = fopen(path, "wb");
    assert(f != NULL);
    fprintf(f, "header_key = ");
    for (int i = 0; i < 32; i++) fprintf(f, "%02x", TEST_HK[i]);
    fprintf(f, "\ntitlekek_00 = ");
    for (int i = 0; i < 16; i++) fprintf(f, "%02x", TEST_TK_KEK[i]);
    fprintf(f, "\nkey_area_key_application_00 = ");
    for (int i = 0; i < 16; i++) fprintf(f, "%02x", TEST_KAK[i]);
    fprintf(f, "\n");
    fclose(f);
}

static void assert_file_eq(const char* path, const uint8_t* expected, size_t len) {
    FILE* f = fopen(path, "rb");
    assert(f != NULL);
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    assert((size_t)sz == len);
    rewind(f);
    uint8_t* buf = (uint8_t*)malloc(len ? len : 1);
    assert(fread(buf, 1, len, f) == len);
    fclose(f);
    assert(memcmp(buf, expected, len) == 0);
    free(buf);
}

int main(void) {
    test_aes_vectors();

    char tmp_template[] = "/tmp/kanso_unpack_XXXXXX";
    char* root = mkdtemp(tmp_template);
    assert(root != NULL);

    char keys_path[512];
    snprintf(keys_path, sizeof(keys_path), "%s/prod.keys", root);
    write_test_keys(keys_path);

    // Payload with 70 KiB RomFS
    const uint8_t main_base[32] = "BASE_EXEFS_MAIN_BINARY_PAYLOAD!";
    size_t rom_len = 70 * 1024;
    uint8_t* rom_base = (uint8_t*)malloc(rom_len);
    for (size_t i = 0; i < rom_len; i++) rom_base[i] = (uint8_t)((i * 13 + 5) & 0xFF);

    const uint8_t rights_id[16] = {0x01,0x02,0x03,0x04,0x05,0x06,0x07,0x08,0,0,0,0,0,0,0,0};
    uint8_t tik[0x2C0];
    memset(tik, 0, sizeof(tik));
    uint8_t enc_tk[16];
    memcpy(enc_tk, TEST_CTR_KEY, 16);
    kanso_test_aes128_encrypt_block(TEST_TK_KEK, enc_tk);
    memcpy(tik + 0x180, enc_tk, 16);
    memcpy(tik + 0x2A0, rights_id, 16);

    size_t p_len = 0, c_len = 0;
    uint8_t* p_nca = make_program_nca(0x0100123456780000ULL, main_base, sizeof(main_base), rom_base, rom_len, rights_id, &p_len);
    uint8_t* c_nca = make_control_nca(0x0100123456780000ULL, "Kanso Test Game", "1.0.0", &c_len);

    // Test 2: NSP (with common ticket)
    MemPfsItem nsp_items[3] = {
        {"0100123456780000.tik", tik, sizeof(tik)},
        {"aaaa0000.nca", p_nca, p_len},
        {"bbbb0000.nca", c_nca, c_len},
    };
    size_t nsp_len = 0;
    uint8_t* nsp = build_pfs0(nsp_items, 3, &nsp_len);
    char nsp_path[512], out_nsp[512];
    snprintf(nsp_path, sizeof(nsp_path), "%s/game.nsp", root);
    snprintf(out_nsp, sizeof(out_nsp), "%s/out_nsp", root);
    FILE* wf = fopen(nsp_path, "wb"); fwrite(nsp, 1, nsp_len, wf); fclose(wf);

    KansoUnpackProgress prog = {0};
    volatile int cancel = 0;
    int rc = kanso_unpack_run(nsp_path, NULL, out_nsp, keys_path, "", &prog, &cancel);
    assert(rc == KANSO_UNPACK_DONE);
    char chk[768];
    snprintf(chk, sizeof(chk), "%s/exefs/main", out_nsp);
    assert_file_eq(chk, main_base, sizeof(main_base));
    snprintf(chk, sizeof(chk), "%s/romfs.bin", out_nsp);
    assert_file_eq(chk, rom_base, rom_len);
    printf("PASS: test_nsp_unpack\n");

    // Test 3a: NSZ Block (NCZBLOCK)
    size_t bncz_len = 0;
    uint8_t* bncz = nca_to_ncz(p_nca, p_len, true, &bncz_len);
    MemPfsItem bnsz_items[2] = { {"aaaa0000.ncz", bncz, bncz_len}, {"bbbb0000.nca", c_nca, c_len} };
    size_t bnsz_len = 0;
    uint8_t* bnsz = build_pfs0(bnsz_items, 2, &bnsz_len);
    char bnsz_path[512], out_bnsz[512];
    snprintf(bnsz_path, sizeof(bnsz_path), "%s/game_block.nsz", root);
    snprintf(out_bnsz, sizeof(out_bnsz), "%s/out_bnsz", root);
    wf = fopen(bnsz_path, "wb"); fwrite(bnsz, 1, bnsz_len, wf); fclose(wf);
    assert(kanso_unpack_run(bnsz_path, NULL, out_bnsz, keys_path, "", &prog, &cancel) == KANSO_UNPACK_DONE);
    snprintf(chk, sizeof(chk), "%s/exefs/main", out_bnsz);
    assert_file_eq(chk, main_base, sizeof(main_base));
    snprintf(chk, sizeof(chk), "%s/romfs.bin", out_bnsz);
    assert_file_eq(chk, rom_base, rom_len);
    printf("PASS: test_nsz_block_unpack\n");

    // Test 3b: NSZ Solid Stream
    size_t sncz_len = 0;
    uint8_t* sncz = nca_to_ncz(p_nca, p_len, false, &sncz_len);
    MemPfsItem snsz_items[2] = { {"aaaa0000.ncz", sncz, sncz_len}, {"bbbb0000.nca", c_nca, c_len} };
    size_t snsz_len = 0;
    uint8_t* snsz = build_pfs0(snsz_items, 2, &snsz_len);
    char snsz_path[512], out_snsz[512];
    snprintf(snsz_path, sizeof(snsz_path), "%s/game_solid.nsz", root);
    snprintf(out_snsz, sizeof(out_snsz), "%s/out_snsz", root);
    wf = fopen(snsz_path, "wb"); fwrite(snsz, 1, snsz_len, wf); fclose(wf);
    assert(kanso_unpack_run(snsz_path, NULL, out_snsz, keys_path, "", &prog, &cancel) == KANSO_UNPACK_DONE);
    snprintf(chk, sizeof(chk), "%s/exefs/main", out_snsz);
    assert_file_eq(chk, main_base, sizeof(main_base));
    snprintf(chk, sizeof(chk), "%s/romfs.bin", out_snsz);
    assert_file_eq(chk, rom_base, rom_len);
    printf("PASS: test_nsz_solid_unpack\n");

    // Test 4: Base + Update BKTR Indirect Relocation + AesCtrEx
    const uint8_t main_upd[32] = "UPDATED_EXEFS_MAIN_1.2.0_PATCH!";
    uint8_t* rom_expected = (uint8_t*)malloc(rom_len);
    memcpy(rom_expected, rom_base, rom_len);
    for (size_t i = 0x4000; i < 0x8000; i++) rom_expected[i] = 0x7E; // Patched middle slice

    MemPfsItem uex_items[1] = {{"main", main_upd, sizeof(main_upd)}};
    size_t upfs_len = 0;
    uint8_t* upfs = build_pfs0(uex_items, 1, &upfs_len);
    size_t usec0_s = 0x4000;
    size_t usec0_l = ((upfs_len + 0x1FF) / 0x200) * 0x200;
    size_t usec1_s = usec0_s + usec0_l;
    size_t patch_data_len = 0x4000;
    size_t ind_tbl_len = 0x4000 + 16 + 3 * 0x14; // 1 L1 header + 1 entry set (3 relocs)
    size_t ex_tbl_len = 0x4000 + 16 + 1 * 0x10;  // 1 L1 header + 1 entry set (1 ex entry gen=2)
    size_t ind_off = patch_data_len;
    size_t ex_off = ind_off + ind_tbl_len;
    size_t usec1_raw_len = ex_off + ex_tbl_len;
    size_t usec1_l = ((usec1_raw_len + 0x1FF) / 0x200) * 0x200;

    uint8_t* unca = (uint8_t*)calloc(1, usec1_s + usec1_l);
    memcpy(unca + 0x200, "NCA3", 4);
    unca[0x205] = 0; unca[0x206] = 1;
    w_u64le(unca + 0x210, 0x0100123456780800ULL);
    uint8_t enc_k[16]; memcpy(enc_k, TEST_CTR_KEY, 16);
    kanso_test_aes128_encrypt_block(TEST_KAK, enc_k);
    memcpy(unca + 0x320, enc_k, 16);
    w_u32le(unca + 0x240, (uint32_t)(usec0_s / 0x200));
    w_u32le(unca + 0x244, (uint32_t)((usec0_s + usec0_l) / 0x200));
    w_u32le(unca + 0x250, (uint32_t)(usec1_s / 0x200));
    w_u32le(unca + 0x254, (uint32_t)((usec1_s + usec1_l) / 0x200));

    uint8_t* ufs0 = unca + 0x400;
    ufs0[2] = 1; ufs0[3] = 2; ufs0[4] = 3;
    w_u64le(ufs0 + 0x40, 0); w_u64le(ufs0 + 0x48, upfs_len);
    w_u64le(ufs0 + 0x140, 0x0005000000000001ULL);

    uint8_t* ufs1 = unca + 0x600;
    ufs1[2] = 0; ufs1[3] = 3; ufs1[4] = 4; // BKTR!
    memcpy(ufs1 + 8, "IVFC", 4); w_u32le(ufs1 + 0x14, 2);
    w_u64le(ufs1 + 0x18, 0); w_u64le(ufs1 + 0x20, rom_len);
    w_u64le(ufs1 + 0x100, ind_off); w_u64le(ufs1 + 0x108, ind_tbl_len);
    memcpy(ufs1 + 0x110, "BKTR", 4); w_u32le(ufs1 + 0x118, 3);
    w_u64le(ufs1 + 0x120, ex_off); w_u64le(ufs1 + 0x128, ex_tbl_len);
    memcpy(ufs1 + 0x130, "BKTR", 4); w_u32le(ufs1 + 0x138, 1);
    w_u64le(ufs1 + 0x140, 0x0005000000000002ULL);

    uint8_t uu0[8], uu1[8], uu1_gen2[8];
    for (int i = 0; i < 8; i++) {
        uu0[i] = ufs0[0x147 - i];
        uu1[i] = ufs1[0x147 - i];
        uu1_gen2[i] = ufs1[0x147 - i];
    }
    uu1_gen2[4] = 0; uu1_gen2[5] = 0; uu1_gen2[6] = 0; uu1_gen2[7] = 2; // gen=2 BE

    memcpy(unca + usec0_s, upfs, upfs_len);
    kanso_test_aes128_ctr(TEST_CTR_KEY, uu0, usec0_s, unca + usec0_s, usec0_l);

    // Patch payload encrypted with gen=2, tables encrypted with plain uu1
    uint8_t* sec1 = unca + usec1_s;
    memset(sec1, 0x7E, patch_data_len);
    kanso_test_aes128_ctr(TEST_CTR_KEY, uu1_gen2, usec1_s, sec1, patch_data_len);

    // Ind table: 3 entries: [0,0x4000)->base:0, [0x4000,0x8000)->upd:0, [0x8000,rom_len)->base:0x8000
    uint8_t* itbl = (uint8_t*)calloc(1, ind_tbl_len);
    w_u32le(itbl + 4, 1); w_u64le(itbl + 8, rom_len);
    w_u32le(itbl + 0x4000 + 4, 3);
    uint8_t* ie = itbl + 0x4000 + 16;
    w_u64le(ie, 0); w_u64le(ie + 8, 0); w_u32le(ie + 16, 0);
    w_u64le(ie + 0x14, 0x4000); w_u64le(ie + 0x14 + 8, 0); w_u32le(ie + 0x14 + 16, 1);
    w_u64le(ie + 0x28, 0x8000); w_u64le(ie + 0x28 + 8, 0x8000); w_u32le(ie + 0x28 + 16, 0);
    kanso_test_aes128_ctr(TEST_CTR_KEY, uu1, usec1_s + ind_off, itbl, ind_tbl_len);
    memcpy(sec1 + ind_off, itbl, ind_tbl_len);
    free(itbl);

    // AesCtrEx table: [0, patch_data_len) enc=3 gen=2
    uint8_t* etbl = (uint8_t*)calloc(1, ex_tbl_len);
    w_u32le(etbl + 4, 1); w_u64le(etbl + 8, patch_data_len);
    w_u32le(etbl + 0x4000 + 4, 1);
    uint8_t* ee = etbl + 0x4000 + 16;
    w_u64le(ee, 0); ee[8] = 3; w_u32le(ee + 12, 2);
    kanso_test_aes128_ctr(TEST_CTR_KEY, uu1, usec1_s + ex_off, etbl, ex_tbl_len);
    memcpy(sec1 + ex_off, etbl, ex_tbl_len);
    free(etbl);
    xts_encrypt_nintendo(TEST_HK, unca, 0xC00, 0x200, 0);

    size_t uc_len = 0;
    uint8_t* uc_nca = make_control_nca(0x0100123456780800ULL, "Kanso Test Game", "1.2.0", &uc_len);
    MemPfsItem unsp_items[2] = { {"cccc0000.nca", unca, usec1_s + usec1_l}, {"dddd0000.nca", uc_nca, uc_len} };
    size_t unsp_len = 0;
    uint8_t* unsp = build_pfs0(unsp_items, 2, &unsp_len);
    char unsp_path[512], out_bktr[512];
    snprintf(unsp_path, sizeof(unsp_path), "%s/upd.nsp", root);
    snprintf(out_bktr, sizeof(out_bktr), "%s/out_bktr", root);
    wf = fopen(unsp_path, "wb"); fwrite(unsp, 1, unsp_len, wf); fclose(wf);

    int bktr_rc = kanso_unpack_run(nsp_path, unsp_path, out_bktr, keys_path, "", &prog, &cancel);
    if (bktr_rc != KANSO_UNPACK_DONE) {
        fprintf(stderr, "BKTR test failed rc=%d phase=%s error=%s\n", bktr_rc, prog.phase, prog.error);
    }
    assert(bktr_rc == KANSO_UNPACK_DONE);
    snprintf(chk, sizeof(chk), "%s/exefs/main", out_bktr);
    assert_file_eq(chk, main_upd, sizeof(main_upd));
    snprintf(chk, sizeof(chk), "%s/romfs.bin", out_bktr);
    assert_file_eq(chk, rom_expected, rom_len);
    printf("PASS: test_base_plus_update_bktr_merge\n");

    // Test 5: Cancellation cleans up partial output
    char out_cancel[512];
    snprintf(out_cancel, sizeof(out_cancel), "%s/out_cancel", root);
    cancel = 1;
    assert(kanso_unpack_run(nsp_path, NULL, out_cancel, keys_path, "", &prog, &cancel) == KANSO_UNPACK_CANCELLED);
    snprintf(chk, sizeof(chk), "%s/info.txt", out_cancel);
    assert(access(chk, F_OK) != 0);
    printf("PASS: test_cancel_rollback\n");

    free(upfs); free(unca); free(uc_nca); free(unsp);
    free(bncz); free(bnsz); free(sncz); free(snsz);
    free(p_nca); free(c_nca); free(nsp);
    free(rom_base); free(rom_expected);
    printf("ALL 5 KANSO UNPACK TESTS PASSED!\n");
    return 0;
}
