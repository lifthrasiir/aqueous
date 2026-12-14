// daqr.h -- Independent Aqueous Archive Format decompressor in a single C99 header
// Uses WAH JIT (wahjit.h) for WebAssembly modules and libzstd for Zstandard blocks.
// Public API is C++11-compatible. Define DAQR_IMPLEMENTATION in one translation unit;
// optionally define DAQR_MAIN to include the standalone CLI entry point.
//
// Dedicated to the public domain; where that is not possible, licensed under the MIT No
// Attribution license (SPDX: MIT-0), as is the Aqueous repository it is part of (LICENSE.txt):
// https://github.com/lifthrasiir/aqueous

#ifndef DAQR_H
#define DAQR_H

////////////////////////////////////////////////////////////////////////////////
// Public API //////////////////////////////////////////////////////////////////
////////////////////////////////////////////////////////////////////////////////

#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif
#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include <stdio.h>

#ifdef __cplusplus
extern "C" {
#endif

#define DAQR_VERSION 2692

typedef enum {
    DAQR_OK                =  0,
    DAQR_ERROR_INVALID     = -1, // Invalid archive (exit code 3)
    DAQR_ERROR_DECRYPTION  = -2, // Decryption failure / wrong or missing passphrase (exit code 4)
    DAQR_ERROR_RESOURCE    = -3, // Resource limit exceeded (exit code 5)
    DAQR_ERROR_UNSUPPORTED = -4, // Unsupported critical block type or unknown shorthand (exit code 6)
    DAQR_ERROR_BASE        = -5, // Overlay archive missing base or failed import (exit code 8)
    DAQR_ERROR_IO          = -6, // Filesystem / I/O error (exit code 1)
    DAQR_ERROR_OOM         = -7, // Out of memory (exit code 5)
    DAQR_ERROR_MISUSE      = -8, // Invalid API argument (exit code 1)
} daqr_error_t;

const char *daqr_strerror(daqr_error_t err);
int daqr_exit_code(daqr_error_t err);

// Text encoding in Aqueous archive model (entry names, link targets)
typedef enum {
    DAQR_TEXT_WTF8 = 0,
    DAQR_TEXT_RAW  = 1,
} daqr_text_encoding_t;

typedef struct {
    uint8_t *data;
    size_t len;
} daqr_bytes_t;

typedef struct {
    daqr_text_encoding_t encoding;
    uint8_t *bytes;
    size_t len;
} daqr_text_t;

// Generic CBOR value for extensible metadata & entry extras
typedef enum {
    DAQR_CBOR_UINT = 0,
    DAQR_CBOR_NINT,       // Value is -1 - u64
    DAQR_CBOR_BSTR,
    DAQR_CBOR_TSTR,
    DAQR_CBOR_ARRAY,
    DAQR_CBOR_MAP,
    DAQR_CBOR_TAG,
    DAQR_CBOR_BOOL,
    DAQR_CBOR_NULL,
    DAQR_CBOR_UNDEF,
    DAQR_CBOR_SIMPLE,     // Simple value other than bool/null/undef
    DAQR_CBOR_FLOAT,      // Stored as IEEE 754 double; float_bits holds width (16/32/64)
} daqr_cbor_kind_t;

typedef struct daqr_cbor_s daqr_cbor_t;

typedef struct {
    daqr_cbor_t *key;
    daqr_cbor_t *val;
} daqr_cbor_kv_t;

struct daqr_cbor_s {
    daqr_cbor_kind_t kind;
    union {
        uint64_t u;            // UINT, NINT (-1 - u), SIMPLE
        bool b;                // BOOL
        struct {
            double f;
            uint8_t bits;      // 16, 32, or 64
        } flt;
        daqr_bytes_t bytes;    // BSTR, TSTR (NUL-terminated for convenience)
        struct {
            daqr_cbor_t *items;
            size_t len;
            size_t cap;
        } arr;
        struct {
            daqr_cbor_kv_t *entries;
            size_t len;
            size_t cap;
        } map;
        struct {
            uint64_t tag;
            daqr_cbor_t *item;
        } tag;
    } v;
};

typedef struct {
    daqr_cbor_t name;          // aqr-name CBOR item
    daqr_bytes_t content;
    bool lost;                 // Only for salvage mode
} daqr_fork_t;

typedef enum {
    DAQR_NODE_DIR = 0,
    DAQR_NODE_FILE,
    DAQR_NODE_LINK,
    DAQR_NODE_FIFO,
    DAQR_NODE_CHARDEV,
    DAQR_NODE_BLOCKDEV,
    DAQR_NODE_UNKNOWN,
    DAQR_NODE_TOMBSTONE,       // Internal only during segment merging
} daqr_node_kind_t;

typedef struct daqr_node_s daqr_node_t;

typedef struct {
    daqr_text_t name;
    daqr_node_t *node;
} daqr_child_t;

struct daqr_node_s {
    daqr_node_kind_t kind;
    daqr_cbor_t *extra;        // NULL if absent
    daqr_fork_t *forks;
    size_t fork_count;
    size_t fork_cap;
    union {
        struct {
            daqr_child_t *children;
            size_t count;
            size_t cap;
        } dir;
        struct {
            daqr_bytes_t content;
            bool lost;
            bool has_link_group;
            bool link_group_is_wide; // true if archive-wide (negative), false if segment-local
            uint64_t link_group_seg; // segment index for segment-local
            uint64_t link_group_val;
        } file;
        struct {
            daqr_text_t target;
        } link;
        struct {
            uint64_t major;
            uint64_t minor;
        } dev;
        struct {
            uint64_t kind_id;
            daqr_bytes_t data;
        } unk;
    } u;
};

typedef struct {
    daqr_node_t *root;
    daqr_cbor_t extra;         // Always DAQR_CBOR_MAP
} daqr_archive_t;

typedef enum {
    DAQR_MODE_NORMAL  = 0,
    DAQR_MODE_REPAIR  = 1,
    DAQR_MODE_SALVAGE = 2
} daqr_repair_mode_t;

typedef struct {
    const uint8_t *passphrase;
    size_t passphrase_len;
    bool has_passphrase;

    const daqr_archive_t *base;        // Optional base archive value for overlays
    const char *dictionary_registry;   // Optional directory for shorthand dict blocks (0x50)
    const char *module_registry;       // Optional directory for shorthand module blocks (0x60)

    // Untrusted archive resource limits (0 = sensible spec-guaranteed defaults)
    uint64_t max_window_bytes;         // Default: 128 MiB (C18)
    uint64_t max_module_mem_bytes;     // Default: 512 MiB (M96)
    uint64_t max_module_bytes;         // Default: 16 MiB (G9)
    uint64_t max_entries_per_seg;      // Default: 1<<20 (G9)
    uint64_t max_depth;                // Default: 1024 (G9)
    uint64_t max_path_bytes;           // Default: 32768 (G9)
    uint64_t max_cbor_depth;           // Default: 64 (G9)
    uint8_t  max_scrypt_lg_n;          // Default: 22 (G9)
    uint64_t wasm_deadline_us;         // Default: 60s per module application (0 = 60s, UINT64_MAX = none)

    // Extraction options
    bool allow_escaping_links;
    bool preserve_permissions;
    bool overwrite;
    bool verbose;
    bool quiet;
    bool enable_guard_pages;
    daqr_repair_mode_t repair_mode;
} daqr_options_t;

// Locate an archive inside a byte buffer (handles leading/trailing bytes, PE cert table, trimming).
daqr_error_t daqr_locate_archive(const uint8_t *file, size_t file_len,
                                 size_t *out_offset, size_t *out_len);

// Interpret an Aqueous archive (located bytes) into an archive value.
daqr_error_t daqr_interpret(const uint8_t *input, size_t input_len,
                            const daqr_options_t *opts, daqr_archive_t *out);

// Free all memory owned by a daqr_archive_t.
void daqr_free_archive(daqr_archive_t *arc);

// Read a directory or single file from disk as a base archive value (for overlay archives).
daqr_error_t daqr_read_base_path(const char *path, daqr_archive_t *out);

// Extract an archive value safely to dest_dir (or single_file_path if root is a file node).
daqr_error_t daqr_extract(const daqr_archive_t *arc, const char *dest_dir,
                          const char *single_file_name, const daqr_options_t *opts);

// Print an archive value in EDN format compatible with conformance/tools/check.py.
void daqr_print_edn(const daqr_archive_t *arc, FILE *out);

#ifdef __cplusplus
}
#endif

#endif // DAQR_H

#ifdef DAQR_IMPLEMENTATION

////////////////////////////////////////////////////////////////////////////////
// Implementation //////////////////////////////////////////////////////////////
////////////////////////////////////////////////////////////////////////////////

#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif

#ifndef DAQR_NO_WAH_IMPLEMENTATION
#ifndef WAH_IMPLEMENTATION
#define WAH_IMPLEMENTATION
#endif
#endif

// WAH JIT requires including wahjit.h instead of wah.h
#ifndef WAH_COMPILED_FEATURES
#define WAH_COMPILED_FEATURES (WAH_FEATURE_WASM_V2 | WAH_FEATURE_MULTI_MEMORY | WAH_FEATURE_MEMORY64)
#endif
#include "wahjit.h"

#include <zstd.h>
#include <stdlib.h>
#include <string.h>
#include <limits.h>
#include <errno.h>
#include <math.h>
#include <ctype.h>

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <io.h>
#include <fcntl.h>
#else
#include <unistd.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/time.h>
#include <dirent.h>
#if defined(__linux__)
#include <sys/xattr.h>
#elif defined(__APPLE__)
#include <sys/xattr.h>
#endif
#endif

////////////////////////////////////////////////////////////////////////////////
// 1. Error handling, overflow-safe math, and allocation helpers ///////////////
////////////////////////////////////////////////////////////////////////////////

const char *daqr_strerror(daqr_error_t err) {
    switch (err) {
        case DAQR_OK:                return "ok";
        case DAQR_ERROR_INVALID:     return "invalid archive";
        case DAQR_ERROR_DECRYPTION:  return "decryption failure";
        case DAQR_ERROR_RESOURCE:    return "resource limit exceeded";
        case DAQR_ERROR_UNSUPPORTED: return "unsupported archive feature";
        case DAQR_ERROR_BASE:        return "base failure";
        case DAQR_ERROR_IO:          return "I/O error";
        case DAQR_ERROR_OOM:         return "out of memory";
        case DAQR_ERROR_MISUSE:      return "invalid argument";
        default:                     return "unknown error";
    }
}

int daqr_exit_code(daqr_error_t err) {
    switch (err) {
        case DAQR_OK:                return 0;
        case DAQR_ERROR_INVALID:     return 3;
        case DAQR_ERROR_DECRYPTION:  return 4;
        case DAQR_ERROR_RESOURCE:
        case DAQR_ERROR_OOM:         return 5;
        case DAQR_ERROR_UNSUPPORTED: return 6;
        case DAQR_ERROR_BASE:        return 8;
        default:                     return 1;
    }
}

#define DAQR_CHECK(expr) do { daqr_error_t _e = (expr); if (_e != DAQR_OK) return _e; } while (0)
#define DAQR_CHECK_GOTO(expr, lbl) do { err = (expr); if (err != DAQR_OK) goto lbl; } while (0)
#define DAQR_ENSURE(cond, e) do { if (!(cond)) return (e); } while (0)
#define DAQR_ENSURE_GOTO(cond, e, lbl) do { if (!(cond)) { err = (e); goto lbl; } } while (0)

static bool daqr_add_u64(uint64_t a, uint64_t b, uint64_t *out) {
    if (a > UINT64_MAX - b) return false;
    *out = a + b;
    return true;
}

static bool daqr_mul_u64(uint64_t a, uint64_t b, uint64_t *out) {
    if (a != 0 && b > UINT64_MAX / a) return false;
    *out = a * b;
    return true;
}

static bool daqr_add_sz(size_t a, size_t b, size_t *out) {
    if (a > SIZE_MAX - b) return false;
    *out = a + b;
    return true;
}

static bool daqr_mul_sz(size_t a, size_t b, size_t *out) {
    if (a != 0 && b > SIZE_MAX / a) return false;
    *out = a * b;
    return true;
}

static void *daqr_malloc(size_t n) {
    return malloc(n ? n : 1);
}

static void *daqr_calloc(size_t cnt, size_t sz) {
    size_t tot;
    if (!daqr_mul_sz(cnt, sz, &tot)) return NULL;
    return calloc(cnt ? cnt : 1, sz ? sz : 1);
}

static void *daqr_realloc_array(void *p, size_t cnt, size_t sz) {
    size_t tot;
    if (!daqr_mul_sz(cnt, sz, &tot)) return NULL;
    return realloc(p, tot ? tot : 1);
}

////////////////////////////////////////////////////////////////////////////////
// 2. Binary readers, LEB128, u(n), UTF-8 / WTF-8, Base64 //////////////////////
////////////////////////////////////////////////////////////////////////////////

typedef struct {
    const uint8_t *p;
    size_t len;
    size_t pos;
} daqr_reader_t;

static uint16_t daqr_load_u16le(const uint8_t *p) {
    return (uint16_t)p[0] | ((uint16_t)p[1] << 8);
}

static uint32_t daqr_load_u32le(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static uint64_t daqr_load_u64le(const uint8_t *p) {
    return (uint64_t)daqr_load_u32le(p) | ((uint64_t)daqr_load_u32le(p + 4) << 32);
}

static uint32_t daqr_load_u32be(const uint8_t *p) {
    return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) | ((uint32_t)p[2] << 8) | (uint32_t)p[3];
}

static uint64_t daqr_load_u64be(const uint8_t *p) {
    return ((uint64_t)daqr_load_u32be(p) << 32) | (uint64_t)daqr_load_u32be(p + 4);
}

static void daqr_store_u16le(uint8_t *p, uint16_t v) { p[0] = (uint8_t)(v & 0xFFu); p[1] = (uint8_t)(v >> 8); }
static void daqr_store_u32le(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xFF);
    p[1] = (uint8_t)((v >> 8) & 0xFF);
    p[2] = (uint8_t)((v >> 16) & 0xFF);
    p[3] = (uint8_t)((v >> 24) & 0xFF);
}

static void daqr_store_u64le(uint8_t *p, uint64_t v) {
    daqr_store_u32le(p, (uint32_t)(v & 0xFFFFFFFFu));
    daqr_store_u32le(p + 4, (uint32_t)(v >> 32));
}

static void daqr_store_u32be(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)((v >> 24) & 0xFF);
    p[1] = (uint8_t)((v >> 16) & 0xFF);
    p[2] = (uint8_t)((v >> 8) & 0xFF);
    p[3] = (uint8_t)(v & 0xFF);
}

static void daqr_store_u64be(uint8_t *p, uint64_t v) {
    daqr_store_u32be(p, (uint32_t)(v >> 32));
    daqr_store_u32be(p + 4, (uint32_t)(v & 0xFFFFFFFFu));
}

static bool daqr_read_u8(daqr_reader_t *r, uint8_t *out) {
    if (r->pos >= r->len) return false;
    *out = r->p[r->pos++];
    return true;
}

static bool daqr_read_u16le(daqr_reader_t *r, uint16_t *out) {
    if (r->len - r->pos < 2) return false;
    *out = daqr_load_u16le(r->p + r->pos);
    r->pos += 2;
    return true;
}

static bool daqr_read_u32le(daqr_reader_t *r, uint32_t *out) {
    if (r->len - r->pos < 4) return false;
    *out = daqr_load_u32le(r->p + r->pos);
    r->pos += 4;
    return true;
}

static bool daqr_read_u64le(daqr_reader_t *r, uint64_t *out) {
    if (r->len - r->pos < 8) return false;
    *out = daqr_load_u64le(r->p + r->pos);
    r->pos += 8;
    return true;
}

static bool daqr_read_bytes(daqr_reader_t *r, const uint8_t **out, size_t n) {
    if (r->len - r->pos < n) return false;
    *out = r->p + r->pos;
    r->pos += n;
    return true;
}

// K1: u(n) width
static size_t daqr_u_width(uint64_t n) {
    if (n == 0) return 0;
    if (n < 256) return 1;
    if (n < 65536) return 2;
    if (n < (UINT64_C(1) << 32)) return 4;
    return 8;
}

static bool daqr_read_u_n(daqr_reader_t *r, uint64_t n, uint64_t *out) {
    size_t w = daqr_u_width(n);
    if (r->len - r->pos < w) return false;
    uint64_t v = 0;
    if (w == 1) v = r->p[r->pos];
    else if (w == 2) v = daqr_load_u16le(r->p + r->pos);
    else if (w == 4) v = daqr_load_u32le(r->p + r->pos);
    else if (w == 8) v = daqr_load_u64le(r->p + r->pos);
    r->pos += w;
    *out = v;
    return true;
}

// K2, K3, C3: unsigned 64-bit LEB128
static bool daqr_read_leb128(daqr_reader_t *r, uint64_t *out, bool require_shortest) {
    uint64_t val = 0;
    unsigned shift = 0;
    for (unsigned i = 0; i < 10; i++) {
        if (r->pos >= r->len) return false;
        uint8_t b = r->p[r->pos++];
        if (i == 9 && b > 1) return false; // K3: must be < 2^64
        val |= (uint64_t)(b & 0x7Fu) << shift;
        if ((b & 0x80u) == 0) {
            if (require_shortest && i > 0 && b == 0) return false; // C3
            *out = val;
            return true;
        }
        shift += 7;
    }
    return false; // K2: at most 10 bytes
}

// Strict UTF-8 (allow_surrogates=false) and WTF-8 (allow_surrogates=true, no surrogate pairs)
static bool daqr_validate_utf8_or_wtf8(const uint8_t *s, size_t len, bool allow_surrogates, bool *has_surrogate) {
    bool prev_high_surr = false;
    bool found_surr = false;
    size_t i = 0;
    while (i < len) {
        uint8_t b0 = s[i];
        uint32_t cp;
        if (b0 < 0x80) {
            cp = b0;
            i += 1;
        } else if (b0 >= 0xC2 && b0 <= 0xDF) {
            if (i + 1 >= len) return false;
            uint8_t b1 = s[i + 1];
            if ((b1 & 0xC0) != 0x80) return false;
            cp = ((uint32_t)(b0 & 0x1F) << 6) | (uint32_t)(b1 & 0x3F);
            i += 2;
        } else if (b0 >= 0xE0 && b0 <= 0xEF) {
            if (i + 2 >= len) return false;
            uint8_t b1 = s[i + 1], b2 = s[i + 2];
            if ((b1 & 0xC0) != 0x80 || (b2 & 0xC0) != 0x80) return false;
            if (b0 == 0xE0 && b1 < 0xA0) return false; // overlong
            cp = ((uint32_t)(b0 & 0x0F) << 12) | ((uint32_t)(b1 & 0x3F) << 6) | (uint32_t)(b2 & 0x3F);
            if (cp >= 0xD800 && cp <= 0xDFFF) {
                if (!allow_surrogates) return false;
                found_surr = true;
                if (cp >= 0xDC00 && prev_high_surr) return false; // WTF-8 forbids surrogate pair
                prev_high_surr = (cp <= 0xDBFF);
                i += 3;
                continue;
            }
            i += 3;
        } else if (b0 >= 0xF0 && b0 <= 0xF4) {
            if (i + 3 >= len) return false;
            uint8_t b1 = s[i + 1], b2 = s[i + 2], b3 = s[i + 3];
            if ((b1 & 0xC0) != 0x80 || (b2 & 0xC0) != 0x80 || (b3 & 0xC0) != 0x80) return false;
            if (b0 == 0xF0 && b1 < 0x90) return false; // overlong
            if (b0 == 0xF4 && b1 > 0x8F) return false; // > U+10FFFF
            cp = ((uint32_t)(b0 & 0x07) << 18) | ((uint32_t)(b1 & 0x3F) << 12) |
                 ((uint32_t)(b2 & 0x3F) << 6) | (uint32_t)(b3 & 0x3F);
            i += 4;
        } else {
            return false;
        }
        (void)cp;
        prev_high_surr = false;
    }
    if (has_surrogate) *has_surrogate = found_surr;
    return true;
}

static size_t daqr_base64_nopad(const uint8_t *in, size_t len, char *out) {
    static const char tbl[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    size_t i = 0, j = 0;
    while (i + 3 <= len) {
        uint32_t v = ((uint32_t)in[i] << 16) | ((uint32_t)in[i + 1] << 8) | in[i + 2];
        out[j++] = tbl[(v >> 18) & 63];
        out[j++] = tbl[(v >> 12) & 63];
        out[j++] = tbl[(v >> 6) & 63];
        out[j++] = tbl[v & 63];
        i += 3;
    }
    if (i < len) {
        uint32_t v = (uint32_t)in[i] << 16;
        if (i + 1 < len) v |= (uint32_t)in[i + 1] << 8;
        out[j++] = tbl[(v >> 18) & 63];
        out[j++] = tbl[(v >> 12) & 63];
        if (i + 1 < len) out[j++] = tbl[(v >> 6) & 63];
    }
    out[j] = '\0';
    return j;
}

////////////////////////////////////////////////////////////////////////////////
// 3. Embedded Hashing & Cryptography (XXH64, SHA-256, SHA-512/256, age v1) ////
////////////////////////////////////////////////////////////////////////////////

static inline uint64_t daqr_rotl64(uint64_t x, unsigned r) {
    return (x << r) | (x >> (64 - r));
}
static inline uint64_t daqr_rotr64(uint64_t x, unsigned r) {
    return (x >> r) | (x << (64 - r));
}
static inline uint32_t daqr_rotl32(uint32_t x, unsigned r) {
    return (x << r) | (x >> (32 - r));
}
static inline uint32_t daqr_rotr32(uint32_t x, unsigned r) {
    return (x >> r) | (x << (32 - r));
}

// --- XXH64 ---
static uint64_t daqr_xxh64(const uint8_t *data, size_t len, uint64_t seed) {
    const uint64_t P1 = UINT64_C(0x9E3779B185EBCA87);
    const uint64_t P2 = UINT64_C(0xC2B2AE3D27D4EB4F);
    const uint64_t P3 = UINT64_C(0x165667B19E3779F9);
    const uint64_t P4 = UINT64_C(0x85EBCA77C2B2AE63);
    const uint64_t P5 = UINT64_C(0x27D4EB2F165667C5);
    const uint8_t *p = data;
    const uint8_t *end = data + len;
    uint64_t h;
    if (len >= 32) {
        uint64_t v1 = seed + P1 + P2;
        uint64_t v2 = seed + P2;
        uint64_t v3 = seed;
        uint64_t v4 = seed - P1;
        const uint8_t *lim = end - 32;
        do {
            v1 = daqr_rotl64(v1 + daqr_load_u64le(p) * P2, 31) * P1; p += 8;
            v2 = daqr_rotl64(v2 + daqr_load_u64le(p) * P2, 31) * P1; p += 8;
            v3 = daqr_rotl64(v3 + daqr_load_u64le(p) * P2, 31) * P1; p += 8;
            v4 = daqr_rotl64(v4 + daqr_load_u64le(p) * P2, 31) * P1; p += 8;
        } while (p <= lim);
        h = daqr_rotl64(v1, 1) + daqr_rotl64(v2, 7) + daqr_rotl64(v3, 12) + daqr_rotl64(v4, 18);
        v1 = daqr_rotl64(v1 * P2, 31) * P1; h = (h ^ v1) * P1 + P4;
        v2 = daqr_rotl64(v2 * P2, 31) * P1; h = (h ^ v2) * P1 + P4;
        v3 = daqr_rotl64(v3 * P2, 31) * P1; h = (h ^ v3) * P1 + P4;
        v4 = daqr_rotl64(v4 * P2, 31) * P1; h = (h ^ v4) * P1 + P4;
    } else {
        h = seed + P5;
    }
    h += (uint64_t)len;
    while (p + 8 <= end) {
        uint64_t k = daqr_rotl64(daqr_load_u64le(p) * P2, 31) * P1;
        h = daqr_rotl64(h ^ k, 27) * P1 + P4;
        p += 8;
    }
    if (p + 4 <= end) {
        h = daqr_rotl64(h ^ ((uint64_t)daqr_load_u32le(p) * P1), 23) * P2 + P3;
        p += 4;
    }
    while (p < end) {
        h = daqr_rotl64(h ^ ((uint64_t)(*p++) * P5), 11) * P1;
    }
    h ^= h >> 33; h *= P2;
    h ^= h >> 29; h *= P3;
    h ^= h >> 32;
    return h;
}

// --- SHA-256 ---
typedef struct {
    uint32_t s[8];
    uint64_t count;
    uint8_t buf[64];
} daqr_sha256_ctx_t;

static void daqr_sha256_compress(uint32_t s[8], const uint8_t blk[64]) {
    static const uint32_t K[64] = {
        0x428a2f98u,0x71374491u,0xb5c0fbcfu,0xe9b5dba5u,0x3956c25bu,0x59f111f1u,0x923f82a4u,0xab1c5ed5u,
        0xd807aa98u,0x12835b01u,0x243185beu,0x550c7dc3u,0x72be5d74u,0x80deb1feu,0x9bdc06a7u,0xc19bf174u,
        0xe49b69c1u,0xefbe4786u,0x0fc19dc6u,0x240ca1ccu,0x2de92c6fu,0x4a7484aau,0x5cb0a9dcu,0x76f988dau,
        0x983e5152u,0xa831c66du,0xb00327c8u,0xbf597fc7u,0xc6e00bf3u,0xd5a79147u,0x06ca6351u,0x14292967u,
        0x27b70a85u,0x2e1b2138u,0x4d2c6dfcu,0x53380d13u,0x650a7354u,0x766a0abbu,0x81c2c92eu,0x92722c85u,
        0xa2bfe8a1u,0xa81a664bu,0xc24b8b70u,0xc76c51a3u,0xd192e819u,0xd6990624u,0xf40e3585u,0x106aa070u,
        0x19a4c116u,0x1e376c08u,0x2748774cu,0x34b0bcb5u,0x391c0cb3u,0x4ed8aa4au,0x5b9cca4fu,0x682e6ff3u,
        0x748f82eeu,0x78a5636fu,0x84c87814u,0x8cc70208u,0x90befffau,0xa4506cebu,0xbef9a3f7u,0xc67178f2u
    };
    uint32_t w[64];
    for (int i = 0; i < 16; i++) w[i] = daqr_load_u32be(blk + i * 4);
    for (int i = 16; i < 64; i++) {
        uint32_t s0 = daqr_rotr32(w[i-15], 7) ^ daqr_rotr32(w[i-15], 18) ^ (w[i-15] >> 3);
        uint32_t s1 = daqr_rotr32(w[i-2], 17) ^ daqr_rotr32(w[i-2], 19) ^ (w[i-2] >> 10);
        w[i] = w[i-16] + s0 + w[i-7] + s1;
    }
    uint32_t a=s[0], b=s[1], c=s[2], d=s[3], e=s[4], f=s[5], g=s[6], h=s[7];
    for (int i = 0; i < 64; i++) {
        uint32_t S1 = daqr_rotr32(e, 6) ^ daqr_rotr32(e, 11) ^ daqr_rotr32(e, 25);
        uint32_t ch = (e & f) ^ ((~e) & g);
        uint32_t t1 = h + S1 + ch + K[i] + w[i];
        uint32_t S0 = daqr_rotr32(a, 2) ^ daqr_rotr32(a, 13) ^ daqr_rotr32(a, 22);
        uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
        uint32_t t2 = S0 + maj;
        h = g; g = f; f = e; e = d + t1;
        d = c; c = b; b = a; a = t1 + t2;
    }
    s[0]+=a; s[1]+=b; s[2]+=c; s[3]+=d; s[4]+=e; s[5]+=f; s[6]+=g; s[7]+=h;
}

static void daqr_sha256_init(daqr_sha256_ctx_t *ctx) {
    ctx->s[0]=0x6a09e667u; ctx->s[1]=0xbb67ae85u; ctx->s[2]=0x3c6ef372u; ctx->s[3]=0xa54ff53au;
    ctx->s[4]=0x510e527fu; ctx->s[5]=0x9b05688cu; ctx->s[6]=0x1f83d9abu; ctx->s[7]=0x5be0cd19u;
    ctx->count = 0;
}

static void daqr_sha256_update(daqr_sha256_ctx_t *ctx, const uint8_t *data, size_t len) {
    size_t idx = (size_t)(ctx->count & 63u);
    ctx->count += len;
    if (idx && idx + len >= 64) {
        memcpy(ctx->buf + idx, data, 64 - idx);
        daqr_sha256_compress(ctx->s, ctx->buf);
        data += 64 - idx;
        len -= 64 - idx;
        idx = 0;
    }
    while (len >= 64) {
        daqr_sha256_compress(ctx->s, data);
        data += 64;
        len -= 64;
    }
    if (len) memcpy(ctx->buf + idx, data, len);
}

static void daqr_sha256_final(daqr_sha256_ctx_t *ctx, uint8_t out[32]) {
    uint64_t bits = ctx->count * 8;
    size_t idx = (size_t)(ctx->count & 63u);
    ctx->buf[idx++] = 0x80;
    if (idx > 56) {
        memset(ctx->buf + idx, 0, 64 - idx);
        daqr_sha256_compress(ctx->s, ctx->buf);
        idx = 0;
    }
    memset(ctx->buf + idx, 0, 56 - idx);
    daqr_store_u64be(ctx->buf + 56, bits);
    daqr_sha256_compress(ctx->s, ctx->buf);
    for (int i = 0; i < 8; i++) daqr_store_u32be(out + i * 4, ctx->s[i]);
}

static void daqr_hmac_sha256(const uint8_t *key, size_t klen,
                             const uint8_t *msg, size_t mlen, uint8_t out[32]) {
    uint8_t kblk[64];
    memset(kblk, 0, 64);
    if (klen > 64) {
        daqr_sha256_ctx_t c;
        daqr_sha256_init(&c);
        daqr_sha256_update(&c, key, klen);
        daqr_sha256_final(&c, kblk);
    } else if (klen > 0) {
        memcpy(kblk, key, klen);
    }
    uint8_t pad[64];
    for (int i = 0; i < 64; i++) pad[i] = kblk[i] ^ 0x36u;
    daqr_sha256_ctx_t c;
    daqr_sha256_init(&c);
    daqr_sha256_update(&c, pad, 64);
    if (mlen > 0) daqr_sha256_update(&c, msg, mlen);
    uint8_t inner[32];
    daqr_sha256_final(&c, inner);
    for (int i = 0; i < 64; i++) pad[i] = kblk[i] ^ 0x5cu;
    daqr_sha256_init(&c);
    daqr_sha256_update(&c, pad, 64);
    daqr_sha256_update(&c, inner, 32);
    daqr_sha256_final(&c, out);
}

static void daqr_hkdf_sha256_32(const uint8_t *ikm, size_t ikm_len,
                                const uint8_t *salt, size_t salt_len,
                                const uint8_t *info, size_t info_len,
                                uint8_t out[32]) {
    uint8_t prk[32];
    uint8_t zero_salt[32];
    memset(zero_salt, 0, 32);
    daqr_hmac_sha256(salt_len ? salt : zero_salt, salt_len ? salt_len : 32, ikm, ikm_len, prk);
    uint8_t buf[128];
    memcpy(buf, info, info_len);
    buf[info_len] = 1;
    daqr_hmac_sha256(prk, 32, buf, info_len + 1, out);
}

// --- SHA-512/256 (FIPS 180-4) ---
static void daqr_sha512_256(const uint8_t *data, size_t len, uint8_t out[32]) {
    static const uint64_t K[80] = {
        UINT64_C(0x428a2f98d728ae22),UINT64_C(0x7137449123ef65cd),UINT64_C(0xb5c0fbcfec4d3b2f),UINT64_C(0xe9b5dba58189dbbc),
        UINT64_C(0x3956c25bf348b538),UINT64_C(0x59f111f1b605d019),UINT64_C(0x923f82a4af194f9b),UINT64_C(0xab1c5ed5da6d8118),
        UINT64_C(0xd807aa98a3030242),UINT64_C(0x12835b0145706fbe),UINT64_C(0x243185be4ee4b28c),UINT64_C(0x550c7dc3d5ffb4e2),
        UINT64_C(0x72be5d74f27b896f),UINT64_C(0x80deb1fe3b1696b1),UINT64_C(0x9bdc06a725c71235),UINT64_C(0xc19bf174cf692694),
        UINT64_C(0xe49b69c19ef14ad2),UINT64_C(0xefbe4786384f25e3),UINT64_C(0x0fc19dc68b8cd5b5),UINT64_C(0x240ca1cc77ac9c65),
        UINT64_C(0x2de92c6f592b0275),UINT64_C(0x4a7484aa6ea6e483),UINT64_C(0x5cb0a9dcbd41fbd4),UINT64_C(0x76f988da831153b5),
        UINT64_C(0x983e5152ee66dfab),UINT64_C(0xa831c66d2db43210),UINT64_C(0xb00327c898fb213f),UINT64_C(0xbf597fc7beef0ee4),
        UINT64_C(0xc6e00bf33da88fc2),UINT64_C(0xd5a79147930aa725),UINT64_C(0x06ca6351e003826f),UINT64_C(0x142929670a0e6e70),
        UINT64_C(0x27b70a8546d22ffc),UINT64_C(0x2e1b21385c26c926),UINT64_C(0x4d2c6dfc5ac42aed),UINT64_C(0x53380d139d95b3df),
        UINT64_C(0x650a73548baf63de),UINT64_C(0x766a0abb3c77b2a8),UINT64_C(0x81c2c92e47edaee6),UINT64_C(0x92722c851482353b),
        UINT64_C(0xa2bfe8a14cf10364),UINT64_C(0xa81a664bbc423001),UINT64_C(0xc24b8b70d0f89791),UINT64_C(0xc76c51a30654be30),
        UINT64_C(0xd192e819d6ef5218),UINT64_C(0xd69906245565a910),UINT64_C(0xf40e35855771202a),UINT64_C(0x106aa07032bbd1b8),
        UINT64_C(0x19a4c116b8d2d0c8),UINT64_C(0x1e376c085141ab53),UINT64_C(0x2748774cdf8eeb99),UINT64_C(0x34b0bcb5e19b48a8),
        UINT64_C(0x391c0cb3c5c95a63),UINT64_C(0x4ed8aa4ae3418acb),UINT64_C(0x5b9cca4f7763e373),UINT64_C(0x682e6ff3d6b2b8a3),
        UINT64_C(0x748f82ee5defb2fc),UINT64_C(0x78a5636f43172f60),UINT64_C(0x84c87814a1f0ab72),UINT64_C(0x8cc702081a6439ec),
        UINT64_C(0x90befffa23631e28),UINT64_C(0xa4506cebde82bde9),UINT64_C(0xbef9a3f7b2c67915),UINT64_C(0xc67178f2e372532b),
        UINT64_C(0xca273eceea26619c),UINT64_C(0xd186b8c721c0c207),UINT64_C(0xeada7dd6cde0eb1e),UINT64_C(0xf57d4f7fee6ed178),
        UINT64_C(0x06f067aa72176fba),UINT64_C(0x0a637dc5a2c898a6),UINT64_C(0x113f9804bef90dae),UINT64_C(0x1b710b35131c471b),
        UINT64_C(0x28db77f523047d84),UINT64_C(0x32caab7b40c72493),UINT64_C(0x3c9ebe0a15c9bebc),UINT64_C(0x431d67c49c100d4c),
        UINT64_C(0x4cc5d4becb3e42b6),UINT64_C(0x597f299cfc657e2a),UINT64_C(0x5fcb6fab3ad6faec),UINT64_C(0x6c44198c4a475817)
    };
    uint64_t s[8] = {
        UINT64_C(0x22312194fc2bf72c), UINT64_C(0x9f555fa3c84c64c2),
        UINT64_C(0x2393b86b6f53b151), UINT64_C(0x963877195940eabd),
        UINT64_C(0x96283ee2a88effe3), UINT64_C(0xbe5e1e2553863992),
        UINT64_C(0x2b0199fc2c85b8aa), UINT64_C(0x0eb72ddc81c52ca2)
    };
    uint8_t blk[128];
    size_t pos = 0;
    uint64_t total_len = (uint64_t)len;
    bool padded = false, done = false;
    while (!done) {
        const uint8_t *cur;
        if (len - pos >= 128) {
            cur = data + pos;
            pos += 128;
        } else {
            size_t rem = len - pos;
            memset(blk, 0, 128);
            if (!padded) {
                if (rem > 0) memcpy(blk, data + pos, rem);
                pos += rem;
                blk[rem] = 0x80;
                padded = true;
                if (rem < 112) {
                    daqr_store_u64be(blk + 112, total_len >> 61);
                    daqr_store_u64be(blk + 120, total_len << 3);
                    done = true;
                }
            } else {
                daqr_store_u64be(blk + 112, total_len >> 61);
                daqr_store_u64be(blk + 120, total_len << 3);
                done = true;
            }
            cur = blk;
        }
        uint64_t w[80];
        for (int i = 0; i < 16; i++) w[i] = daqr_load_u64be(cur + i * 8);
        for (int i = 16; i < 80; i++) {
            uint64_t s0 = daqr_rotr64(w[i-15], 1) ^ daqr_rotr64(w[i-15], 8) ^ (w[i-15] >> 7);
            uint64_t s1 = daqr_rotr64(w[i-2], 19) ^ daqr_rotr64(w[i-2], 61) ^ (w[i-2] >> 6);
            w[i] = w[i-16] + s0 + w[i-7] + s1;
        }
        uint64_t a=s[0], b=s[1], c=s[2], d=s[3], e=s[4], f=s[5], g=s[6], h=s[7];
        for (int i = 0; i < 80; i++) {
            uint64_t S1 = daqr_rotr64(e, 14) ^ daqr_rotr64(e, 18) ^ daqr_rotr64(e, 41);
            uint64_t ch = (e & f) ^ ((~e) & g);
            uint64_t t1 = h + S1 + ch + K[i] + w[i];
            uint64_t S0 = daqr_rotr64(a, 28) ^ daqr_rotr64(a, 34) ^ daqr_rotr64(a, 39);
            uint64_t maj = (a & b) ^ (a & c) ^ (b & c);
            uint64_t t2 = S0 + maj;
            h = g; g = f; f = e; e = d + t1;
            d = c; c = b; b = a; a = t1 + t2;
        }
        s[0]+=a; s[1]+=b; s[2]+=c; s[3]+=d; s[4]+=e; s[5]+=f; s[6]+=g; s[7]+=h;
    }
    for (int i = 0; i < 4; i++) daqr_store_u64be(out + i * 8, s[i]);
}

// --- ChaCha20 + Poly1305 (RFC 8439) ---
static void daqr_chacha20_block(const uint8_t key[32], uint32_t counter, const uint8_t nonce[12], uint8_t out[64]) {
    uint32_t st[16] = {
        0x61707865u, 0x3320646eu, 0x79622d32u, 0x6b206574u,
        daqr_load_u32le(key + 0),  daqr_load_u32le(key + 4),  daqr_load_u32le(key + 8),  daqr_load_u32le(key + 12),
        daqr_load_u32le(key + 16), daqr_load_u32le(key + 20), daqr_load_u32le(key + 24), daqr_load_u32le(key + 28),
        counter, daqr_load_u32le(nonce + 0), daqr_load_u32le(nonce + 4), daqr_load_u32le(nonce + 8)
    };
    uint32_t x[16];
    memcpy(x, st, sizeof(x));
#define DAQR_QR(a,b,c,d) do { \
    x[a]+=x[b]; x[d]=daqr_rotl32(x[d]^x[a],16); \
    x[c]+=x[d]; x[b]=daqr_rotl32(x[b]^x[c],12); \
    x[a]+=x[b]; x[d]=daqr_rotl32(x[d]^x[a],8);  \
    x[c]+=x[d]; x[b]=daqr_rotl32(x[b]^x[c],7);  \
} while (0)
    for (int i = 0; i < 10; i++) {
        DAQR_QR(0,4,8,12); DAQR_QR(1,5,9,13); DAQR_QR(2,6,10,14); DAQR_QR(3,7,11,15);
        DAQR_QR(0,5,10,15); DAQR_QR(1,6,11,12); DAQR_QR(2,7,8,13); DAQR_QR(3,4,9,14);
    }
#undef DAQR_QR
    for (int i = 0; i < 16; i++) daqr_store_u32le(out + i * 4, x[i] + st[i]);
}

static void daqr_poly1305_mac(const uint8_t key[32], const uint8_t *msg, size_t len, uint8_t tag[16]) {
    uint32_t r0 = daqr_load_u32le(key + 0) & 0x3ffffffu;
    uint32_t r1 = (daqr_load_u32le(key + 3) >> 2) & 0x3ffff03u;
    uint32_t r2 = (daqr_load_u32le(key + 6) >> 4) & 0x3ffc0ffu;
    uint32_t r3 = (daqr_load_u32le(key + 9) >> 6) & 0x3f03fffu;
    uint32_t r4 = (daqr_load_u32le(key + 12) >> 8) & 0x00fffffu;
    uint32_t s1 = r1 * 5, s2 = r2 * 5, s3 = r3 * 5, s4 = r4 * 5;
    uint32_t h0 = 0, h1 = 0, h2 = 0, h3 = 0, h4 = 0;
    size_t pos = 0;
    while (pos < len) {
        uint8_t blk[17];
        size_t n = (len - pos >= 16) ? 16 : (len - pos);
        memset(blk, 0, sizeof(blk));
        memcpy(blk, msg + pos, n);
        blk[n] = 1;
        pos += n;
        h0 += daqr_load_u32le(blk + 0) & 0x3ffffffu;
        h1 += (daqr_load_u32le(blk + 3) >> 2) & 0x3ffffffu;
        h2 += (daqr_load_u32le(blk + 6) >> 4) & 0x3ffffffu;
        h3 += (daqr_load_u32le(blk + 9) >> 6) & 0x3ffffffu;
        h4 += (daqr_load_u32le(blk + 12) >> 8) | ((uint32_t)blk[16] << 24);
        uint64_t d0 = (uint64_t)h0*r0 + (uint64_t)h1*s4 + (uint64_t)h2*s3 + (uint64_t)h3*s2 + (uint64_t)h4*s1;
        uint64_t d1 = (uint64_t)h0*r1 + (uint64_t)h1*r0 + (uint64_t)h2*s4 + (uint64_t)h3*s3 + (uint64_t)h4*s2;
        uint64_t d2 = (uint64_t)h0*r2 + (uint64_t)h1*r1 + (uint64_t)h2*r0 + (uint64_t)h3*s4 + (uint64_t)h4*s3;
        uint64_t d3 = (uint64_t)h0*r3 + (uint64_t)h1*r2 + (uint64_t)h2*r1 + (uint64_t)h3*r0 + (uint64_t)h4*s4;
        uint64_t d4 = (uint64_t)h0*r4 + (uint64_t)h1*r3 + (uint64_t)h2*r2 + (uint64_t)h3*r1 + (uint64_t)h4*r0;
        uint32_t c;
        c = (uint32_t)(d0 >> 26); h0 = (uint32_t)d0 & 0x3ffffffu; d1 += c;
        c = (uint32_t)(d1 >> 26); h1 = (uint32_t)d1 & 0x3ffffffu; d2 += c;
        c = (uint32_t)(d2 >> 26); h2 = (uint32_t)d2 & 0x3ffffffu; d3 += c;
        c = (uint32_t)(d3 >> 26); h3 = (uint32_t)d3 & 0x3ffffffu; d4 += c;
        c = (uint32_t)(d4 >> 26); h4 = (uint32_t)d4 & 0x3ffffffu; h0 += c * 5;
        c = h0 >> 26; h0 &= 0x3ffffffu; h1 += c;
    }
    uint32_t c;
    c = h1 >> 26; h1 &= 0x3ffffffu; h2 += c;
    c = h2 >> 26; h2 &= 0x3ffffffu; h3 += c;
    c = h3 >> 26; h3 &= 0x3ffffffu; h4 += c;
    c = h4 >> 26; h4 &= 0x3ffffffu; h0 += c * 5;
    c = h0 >> 26; h0 &= 0x3ffffffu; h1 += c;
    uint32_t g0 = h0 + 5; c = g0 >> 26; g0 &= 0x3ffffffu;
    uint32_t g1 = h1 + c; c = g1 >> 26; g1 &= 0x3ffffffu;
    uint32_t g2 = h2 + c; c = g2 >> 26; g2 &= 0x3ffffffu;
    uint32_t g3 = h3 + c; c = g3 >> 26; g3 &= 0x3ffffffu;
    uint32_t g4 = h4 + c - (1u << 26);
    uint32_t mask = (g4 >> 31) - 1u;
    g0 &= mask; g1 &= mask; g2 &= mask; g3 &= mask; g4 &= mask;
    mask = ~mask;
    h0 = (h0 & mask) | g0; h1 = (h1 & mask) | g1; h2 = (h2 & mask) | g2;
    h3 = (h3 & mask) | g3; h4 = (h4 & mask) | g4;
    uint64_t f0 = (uint64_t)(h0 | (h1 << 26)) + daqr_load_u32le(key + 16);
    uint64_t f1 = (uint64_t)((h1 >> 6) | (h2 << 20)) + daqr_load_u32le(key + 20) + (f0 >> 32);
    uint64_t f2 = (uint64_t)((h2 >> 12) | (h3 << 14)) + daqr_load_u32le(key + 24) + (f1 >> 32);
    uint64_t f3 = (uint64_t)((h3 >> 18) | (h4 << 8)) + daqr_load_u32le(key + 28) + (f2 >> 32);
    daqr_store_u32le(tag + 0, (uint32_t)f0);
    daqr_store_u32le(tag + 4, (uint32_t)f1);
    daqr_store_u32le(tag + 8, (uint32_t)f2);
    daqr_store_u32le(tag + 12, (uint32_t)f3);
}

static bool daqr_ct_equal(const uint8_t *a, const uint8_t *b, size_t n) {
    uint8_t diff = 0;
    for (size_t i = 0; i < n; i++) diff |= a[i] ^ b[i];
    return diff == 0;
}

static bool daqr_chacha20_poly1305_decrypt(const uint8_t key[32], const uint8_t nonce[12],
                                           const uint8_t *ct, size_t ct_len,
                                           const uint8_t tag[16], uint8_t *pt) {
    uint8_t poly_key[64];
    daqr_chacha20_block(key, 0, nonce, poly_key);
    // Construct Poly1305 input for empty AAD: ct || pad16(ct) || u64le(0) || u64le(ct_len)
    size_t pad = (16 - (ct_len & 15u)) & 15u;
    size_t mac_len = ct_len + pad + 16;
    uint8_t stack_buf[256];
    uint8_t *mac_in = (mac_len <= sizeof(stack_buf)) ? stack_buf : (uint8_t *)daqr_malloc(mac_len);
    if (!mac_in) return false;
    if (ct_len) memcpy(mac_in, ct, ct_len);
    if (pad) memset(mac_in + ct_len, 0, pad);
    daqr_store_u64le(mac_in + ct_len + pad, 0);
    daqr_store_u64le(mac_in + ct_len + pad + 8, (uint64_t)ct_len);
    uint8_t expected[16];
    daqr_poly1305_mac(poly_key, mac_in, mac_len, expected);
    if (mac_in != stack_buf) free(mac_in);
    if (!daqr_ct_equal(expected, tag, 16)) return false;
    uint32_t ctr = 1;
    size_t pos = 0;
    while (pos < ct_len) {
        uint8_t ks[64];
        daqr_chacha20_block(key, ctr++, nonce, ks);
        size_t n = (ct_len - pos >= 64) ? 64 : (ct_len - pos);
        for (size_t i = 0; i < n; i++) pt[pos + i] = ct[pos + i] ^ ks[i];
        pos += n;
    }
    return true;
}

static void daqr_chacha20_xor(const uint8_t key[32], const uint8_t nonce[12],
                              const uint8_t *in, size_t len, uint8_t *out) {
    uint32_t ctr = 1;
    size_t pos = 0;
    while (pos < len) {
        uint8_t ks[64];
        daqr_chacha20_block(key, ctr++, nonce, ks);
        size_t n = (len - pos >= 64) ? 64 : (len - pos);
        for (size_t i = 0; i < n; i++) out[pos + i] = in[pos + i] ^ ks[i];
        pos += n;
    }
}

// --- scrypt (RFC 7914, r=8, p=1) ---
static void daqr_pbkdf2_hmac_sha256(const uint8_t *pw, size_t pw_len,
                                    const uint8_t *salt, size_t salt_len,
                                    uint8_t *out, size_t dk_len) {
    uint8_t *sb = (uint8_t *)daqr_malloc(salt_len + 4);
    if (!sb) return;
    if (salt_len) memcpy(sb, salt, salt_len);
    uint32_t blk = 1;
    size_t pos = 0;
    while (pos < dk_len) {
        daqr_store_u32be(sb + salt_len, blk++);
        uint8_t u[32];
        daqr_hmac_sha256(pw, pw_len, sb, salt_len + 4, u);
        size_t n = (dk_len - pos >= 32) ? 32 : (dk_len - pos);
        memcpy(out + pos, u, n);
        pos += n;
    }
    free(sb);
}

static void daqr_salsa20_8(uint32_t B[16]) {
    uint32_t x[16];
    memcpy(x, B, sizeof(x));
    for (int i = 0; i < 4; i++) {
        x[ 4] ^= daqr_rotl32(x[ 0]+x[12], 7);  x[ 8] ^= daqr_rotl32(x[ 4]+x[ 0], 9);
        x[12] ^= daqr_rotl32(x[ 8]+x[ 4],13);  x[ 0] ^= daqr_rotl32(x[12]+x[ 8],18);
        x[ 9] ^= daqr_rotl32(x[ 5]+x[ 1], 7);  x[13] ^= daqr_rotl32(x[ 9]+x[ 5], 9);
        x[ 1] ^= daqr_rotl32(x[13]+x[ 9],13);  x[ 5] ^= daqr_rotl32(x[ 1]+x[13],18);
        x[14] ^= daqr_rotl32(x[10]+x[ 6], 7);  x[ 2] ^= daqr_rotl32(x[14]+x[10], 9);
        x[ 6] ^= daqr_rotl32(x[ 2]+x[14],13);  x[10] ^= daqr_rotl32(x[ 6]+x[ 2],18);
        x[ 3] ^= daqr_rotl32(x[15]+x[11], 7);  x[ 7] ^= daqr_rotl32(x[ 3]+x[15], 9);
        x[11] ^= daqr_rotl32(x[ 7]+x[ 3],13);  x[15] ^= daqr_rotl32(x[11]+x[ 7],18);
        x[ 1] ^= daqr_rotl32(x[ 0]+x[ 3], 7);  x[ 2] ^= daqr_rotl32(x[ 1]+x[ 0], 9);
        x[ 3] ^= daqr_rotl32(x[ 2]+x[ 1],13);  x[ 0] ^= daqr_rotl32(x[ 3]+x[ 2],18);
        x[ 6] ^= daqr_rotl32(x[ 5]+x[ 4], 7);  x[ 7] ^= daqr_rotl32(x[ 6]+x[ 5], 9);
        x[ 4] ^= daqr_rotl32(x[ 7]+x[ 6],13);  x[ 5] ^= daqr_rotl32(x[ 4]+x[ 7],18);
        x[11] ^= daqr_rotl32(x[10]+x[ 9], 7);  x[ 8] ^= daqr_rotl32(x[11]+x[10], 9);
        x[ 9] ^= daqr_rotl32(x[ 8]+x[11],13);  x[10] ^= daqr_rotl32(x[ 9]+x[ 8],18);
        x[12] ^= daqr_rotl32(x[15]+x[14], 7);  x[13] ^= daqr_rotl32(x[12]+x[15], 9);
        x[14] ^= daqr_rotl32(x[13]+x[12],13);  x[15] ^= daqr_rotl32(x[14]+x[13],18);
    }
    for (int i = 0; i < 16; i++) B[i] += x[i];
}

static void daqr_scrypt_blockmix_r8(uint32_t B[256], uint32_t Y[256]) {
    uint32_t X[16];
    memcpy(X, B + 15 * 16, 64);
    for (int i = 0; i < 16; i++) {
        for (int k = 0; k < 16; k++) X[k] ^= B[i * 16 + k];
        daqr_salsa20_8(X);
        memcpy(Y + ((i & 1) ? (8 + (i >> 1)) : (i >> 1)) * 16, X, 64);
    }
    memcpy(B, Y, 1024);
}

static daqr_error_t daqr_scrypt_age(const uint8_t *pw, size_t pw_len,
                                    const uint8_t salt_in[16], uint8_t lg_n,
                                    uint8_t out[32]) {
    uint64_t N = UINT64_C(1) << lg_n;
    size_t v_bytes;
    if (!daqr_mul_sz((size_t)N, 1024, &v_bytes)) return DAQR_ERROR_RESOURCE;
    uint32_t *V = (uint32_t *)malloc(v_bytes);
    if (!V) return DAQR_ERROR_OOM;

    uint8_t salt[44];
    memcpy(salt, "age-encryption.org/v1/scrypt", 28);
    memcpy(salt + 28, salt_in, 16);

    uint8_t B_bytes[1024];
    daqr_pbkdf2_hmac_sha256(pw, pw_len, salt, 44, B_bytes, 1024);
    uint32_t B[256], Y[256];
    for (int i = 0; i < 256; i++) B[i] = daqr_load_u32le(B_bytes + i * 4);

    for (uint64_t i = 0; i < N; i++) {
        memcpy(V + i * 256, B, 1024);
        daqr_scrypt_blockmix_r8(B, Y);
    }
    uint64_t mask = N - 1;
    for (uint64_t i = 0; i < N; i++) {
        uint64_t j = (uint64_t)B[15 * 16] & mask;
        const uint32_t *Vj = V + j * 256;
        for (int k = 0; k < 256; k++) B[k] ^= Vj[k];
        daqr_scrypt_blockmix_r8(B, Y);
    }
    free(V);
    for (int i = 0; i < 256; i++) daqr_store_u32le(B_bytes + i * 4, B[i]);
    daqr_pbkdf2_hmac_sha256(pw, pw_len, B_bytes, 1024, out, 32);
    return DAQR_OK;
}

// --- Encrypted archive decryption (E1..E13, S41..S46) ---
static const uint8_t DAQR_HEADER_MAGIC[6]           = {0xF8, 0x04, 0x03, 0x6A, 0xD6, 0xBE};
static const uint8_t DAQR_OVERLAY_HEADER_MAGIC[6]   = {0x69, 0x0D, 0x15, 0xAF, 0xF6, 0xB2};
static const uint8_t DAQR_FOOTER_MAGIC[6]           = {0xFD, 0xAA, 0xAE, 0xDE, 0x85, 0x12};
static const uint8_t DAQR_OVERLAY_FOOTER_MAGIC[6]   = {0xFC, 0x0F, 0x6E, 0x7B, 0x4B, 0xAC};
static const uint8_t DAQR_ENC_HEADER_MAGIC[8]       = {0xF9, 0xCA, 0xF2, 0xA6, 0xD0, 0x2A, 0x01, 0x00};
static const uint8_t DAQR_ENC_MIRROR_HDR_MAGIC[8]   = {0xF9, 0xCA, 0xF2, 0xA6, 0xD0, 0x2A, 0x02, 0x00};

static bool daqr_has_mirrored_header_before(uint64_t m) {
    uint64_t mp1 = m + 1;
    if (mp1 >= 2 && mp1 <= 32 && (mp1 & (mp1 - 1)) == 0) return true;
    if (mp1 >= 64 && (mp1 % 64) == 0) return true;
    return false;
}

static daqr_error_t daqr_decrypt_archive(const uint8_t *input, size_t input_len,
                                         const daqr_options_t *opts,
                                         uint8_t **out_plain, size_t *out_len) {
    bool mirrored = (input_len >= 8 && memcmp(input, DAQR_ENC_MIRROR_HDR_MAGIC, 8) == 0);
    size_t hdr_len = mirrored ? 113 : 105; // 8 magic + 97 fields + (8 checksum if mirrored)
    DAQR_ENSURE(input_len >= hdr_len, DAQR_ERROR_INVALID); // S41
    uint8_t lg_wf = input[8];
    DAQR_ENSURE(lg_wf >= 0x0C && lg_wf < 0x3F, DAQR_ERROR_INVALID); // E2
    if (mirrored) {
        uint64_t want_csum = daqr_load_u64le(input + 105);
        uint64_t got_csum = daqr_xxh64(input, 105, 0);
        DAQR_ENSURE(want_csum == got_csum, DAQR_ERROR_INVALID); // E3, S42
    }
    uint8_t max_wf = (opts && opts->max_scrypt_lg_n) ? opts->max_scrypt_lg_n : 22;
    DAQR_ENSURE(lg_wf <= max_wf, DAQR_ERROR_RESOURCE); // S43
    DAQR_ENSURE(opts && opts->has_passphrase, DAQR_ERROR_DECRYPTION); // S44

    const uint8_t *ephem = input + 9;       // 16 bytes
    const uint8_t *enc_fk = input + 25;     // 32 bytes
    const uint8_t *hdr_mac = input + 57;    // 32 bytes
    const uint8_t *nonce16 = input + 89;    // 16 bytes

    uint8_t wrap_key[32];
    DAQR_CHECK(daqr_scrypt_age(opts->passphrase, opts->passphrase_len, ephem, lg_wf, wrap_key));
    uint8_t zero_nonce[12];
    memset(zero_nonce, 0, 12);
    uint8_t file_key[16];
    if (!daqr_chacha20_poly1305_decrypt(wrap_key, zero_nonce, enc_fk, 16, enc_fk + 16, file_key)) {
        return DAQR_ERROR_DECRYPTION; // S44
    }

    // E4: Reconstruct textual age v1 header up to "---"
    char b64_ephem[32], b64_fk[64];
    daqr_base64_nopad(ephem, 16, b64_ephem);
    daqr_base64_nopad(enc_fk, 32, b64_fk);
    char age_hdr[256];
    int age_hdr_len = snprintf(age_hdr, sizeof(age_hdr),
        "age-encryption.org/v1\n-> scrypt %s %u\n%s\n---",
        b64_ephem, (unsigned)lg_wf, b64_fk);
    DAQR_ENSURE(age_hdr_len > 0 && (size_t)age_hdr_len < sizeof(age_hdr), DAQR_ERROR_INVALID);

    uint8_t mac_key[32], expected_mac[32];
    daqr_hkdf_sha256_32(file_key, 16, NULL, 0, (const uint8_t *)"header", 6, mac_key);
    daqr_hmac_sha256(mac_key, 32, (const uint8_t *)age_hdr, (size_t)age_hdr_len, expected_mac);
    DAQR_ENSURE(daqr_ct_equal(expected_mac, hdr_mac, 32), DAQR_ERROR_INVALID); // S45

    // E5..E9: Decrypt STREAM chunks
    uint8_t payload_key[32];
    daqr_hkdf_sha256_32(file_key, 16, nonce16, 16, (const uint8_t *)"payload", 7, payload_key);

    const uint8_t *p = input + hdr_len;
    size_t rem = input_len - hdr_len;
    DAQR_ENSURE(rem >= 16, DAQR_ERROR_INVALID);

    // Upper bound on plaintext length is rem
    uint8_t *plain = (uint8_t *)daqr_malloc(rem);
    if (!plain) return DAQR_ERROR_OOM;
    size_t plain_len = 0;
    uint64_t chunk_idx = 0;

    for (;;) {
        if (mirrored && daqr_has_mirrored_header_before(chunk_idx)) {
            if (rem < 117 + 17) { free(plain); return DAQR_ERROR_INVALID; }
            p += 117; // E9: mirrored header content does not affect interpretation
            rem -= 117;
        }
        bool is_last = (rem <= 65552);
        size_t chunk_sz = is_last ? rem : 65552;
        if (chunk_sz < 16 || (chunk_idx > 0 && is_last && chunk_sz == 16)) {
            free(plain);
            return DAQR_ERROR_INVALID;
        }
        size_t pt_sz = chunk_sz - 16;
        uint8_t cnonce[12];
        memset(cnonce, 0, 12);
        daqr_store_u64be(cnonce + 3, chunk_idx);
        cnonce[11] = is_last ? 1 : 0;
        if (!daqr_chacha20_poly1305_decrypt(payload_key, cnonce, p, pt_sz, p + pt_sz, plain + plain_len)) {
            free(plain);
            return DAQR_ERROR_INVALID; // S45
        }
        plain_len += pt_sz;
        p += chunk_sz;
        rem -= chunk_sz;
        chunk_idx++;
        if (is_last) break;
    }

    *out_plain = plain;
    *out_len = plain_len;
    return DAQR_OK;
}

////////////////////////////////////////////////////////////////////////////////
// 4. Zstandard Raw Block Decompression via libzstd (C17..C23, D7..D16, F40..F46)
////////////////////////////////////////////////////////////////////////////////

static uint64_t daqr_zstd_window_size(uint8_t wd) {
    uint32_t exp = wd >> 3;
    uint32_t mant = wd & 7u;
    uint64_t base = UINT64_C(1) << (10 + exp);
    return base + (base / 8) * mant;
}

// Validate raw Zstd block sequence (C17, C20..C23, F40..F43)
static daqr_error_t daqr_validate_zstd_blocks(const uint8_t *data, size_t len, uint64_t block_max_sz) {
    DAQR_ENSURE(len >= 3, DAQR_ERROR_INVALID); // C21: at least one block
    size_t pos = 0;
    bool seen_last = false;
    while (pos < len) {
        DAQR_ENSURE(!seen_last, DAQR_ERROR_INVALID); // C22, C23: no bytes after last block
        DAQR_ENSURE(len - pos >= 3, DAQR_ERROR_INVALID);
        uint32_t hdr = (uint32_t)data[pos] | ((uint32_t)data[pos + 1] << 8) | ((uint32_t)data[pos + 2] << 16);
        pos += 3;
        bool last = (hdr & 1u) != 0;
        uint32_t btype = (hdr >> 1) & 3u;
        uint32_t bsize = hdr >> 3;
        DAQR_ENSURE(btype != 3u, DAQR_ERROR_INVALID); // Reserved block type
        DAQR_ENSURE((uint64_t)bsize <= block_max_sz, DAQR_ERROR_INVALID); // C17, F43
        size_t consume = (btype == 1u) ? 1u : (size_t)bsize;
        DAQR_ENSURE(len - pos >= consume, DAQR_ERROR_INVALID);
        pos += consume;
        if (last) seen_last = true;
    }
    DAQR_ENSURE(seen_last, DAQR_ERROR_INVALID); // C23: last block must be final
    return DAQR_OK;
}

typedef struct {
    bool has_entropy_tables;
    uint8_t *raw;        // Decoded dictionary data
    size_t raw_len;
    size_t content_off;  // Offset of `content` inside `raw` (0 for raw content dict)
    size_t content_len;  // Length of `content` (>= 8, D12)
    ZSTD_DDict *ddict;   // Cached libzstd DDict
} daqr_dict_t;

static void daqr_free_dict(daqr_dict_t *d) {
    if (d->ddict) ZSTD_freeDDict(d->ddict);
    free(d->raw);
    *d = (daqr_dict_t){0};
}

// Parse Huffman + 3 FSE tables in Zstandard dictionary (RFC 8878 Section 5)
// to find exact offset of repeat_offsets (12 bytes) and content (D7..D12).
static bool daqr_skip_fse_table(const uint8_t *p, size_t len, size_t *pos, unsigned max_sym, unsigned max_log) {
    if (*pos >= len) return false;
    uint32_t bitbuf = 0;
    unsigned bitcnt = 0;
    size_t cur = *pos;
    unsigned acc_log = 0;
    // Read first 4 bits: Accuracy_Log - 5
    bitbuf = p[cur++]; bitcnt = 8;
    acc_log = (bitbuf & 0xFu) + 5;
    bitbuf >>= 4; bitcnt -= 4;
    if (acc_log > max_log) return false;

    int remaining = (1 << acc_log) + 1;
    int threshold = 1 << acc_log;
    unsigned nb_bits = acc_log + 1;
    unsigned sym = 0;
    bool prev0 = false;

    while (remaining > 1 && sym <= max_sym) {
        if (prev0) {
            while (1) {
                while (bitcnt < 2 && cur < len) { bitbuf |= (uint32_t)p[cur++] << bitcnt; bitcnt += 8; }
                if (bitcnt < 2) return false;
                unsigned rep = bitbuf & 3u;
                bitbuf >>= 2; bitcnt -= 2;
                sym += rep;
                if (sym > max_sym + 1) return false;
                if (rep < 3) break;
            }
            prev0 = false;
            if (sym > max_sym) break;
        }
        while (bitcnt < nb_bits && cur < len) { bitbuf |= (uint32_t)p[cur++] << bitcnt; bitcnt += 8; }
        if (bitcnt < nb_bits - 1) return false;
        int max_val = 2 * threshold - 1 - remaining;
        int val = (int)(bitbuf & ((1u << (nb_bits - 1)) - 1u));
        if (val < max_val) {
            bitbuf >>= (nb_bits - 1);
            bitcnt -= (nb_bits - 1);
        } else {
            if (bitcnt < nb_bits) return false;
            val = (int)(bitbuf & ((1u << nb_bits) - 1u));
            bitbuf >>= nb_bits;
            bitcnt -= nb_bits;
            if (val >= threshold) val -= max_val;
        }
        int count = val - 1;
        if (count == -1) remaining -= 1;
        else remaining -= count;
        if (remaining < 1) return false;
        prev0 = (count == 0);
        sym++;
        while (remaining < threshold) {
            nb_bits--;
            threshold >>= 1;
        }
    }
    if (remaining != 1) return false;
    // Rewind unread whole bytes from bitbuf
    cur -= (bitcnt / 8);
    *pos = cur;
    return true;
}

static bool daqr_parse_zstd_dict_header(const uint8_t *raw, size_t len, size_t *out_content_off) {
    if (len < 1 + 12 + 8) return false;
    size_t pos = 0;
    // 1. Huffman table description (RFC 8878 Section 4.2.1)
    uint8_t hhdr = raw[pos++];
    if (hhdr < 128) {
        // FSE-compressed weights of size hhdr bytes
        if (len - pos < hhdr) return false;
        pos += hhdr;
    } else {
        // Direct 4-bit weights: num_weights = hhdr - 127, bytes = (num_weights + 1) / 2
        size_t nw = (size_t)(hhdr - 127);
        size_t nbytes = (nw + 1) / 2;
        if (len - pos < nbytes) return false;
        pos += nbytes;
    }
    // 2. Three FSE tables: Offset (max 31, log 8), Match Length (max 52, log 9), Literal Length (max 35, log 9)
    if (!daqr_skip_fse_table(raw, len, &pos, 31, 8)) return false;
    if (!daqr_skip_fse_table(raw, len, &pos, 52, 9)) return false;
    if (!daqr_skip_fse_table(raw, len, &pos, 35, 9)) return false;
    // 3. Three u32le repeat offsets + at least 8 bytes of content (D8, D9, D12)
    if (len - pos < 12 + 8) return false;
    size_t content_off = pos + 12;
    size_t content_len = len - content_off;
    for (int i = 0; i < 3; i++) {
        uint32_t ro = daqr_load_u32le(raw + pos + i * 4);
        if (ro < 1 || (size_t)ro > content_len) return false; // D9
    }
    *out_content_off = content_off;
    return true;
}

static daqr_error_t daqr_init_dict(daqr_dict_t *d, uint8_t *raw, size_t raw_len, bool has_entropy_tables) {
    *d = (daqr_dict_t){0};
    if (!has_entropy_tables) {
        DAQR_ENSURE(raw_len >= 8, DAQR_ERROR_INVALID); // D12
        d->content_off = 0;
        d->content_len = raw_len;
        d->ddict = NULL; // Used via ZSTD_DCtx_refPrefix (raw content even if starting with dict magic, D10)
    } else {
        size_t content_off = 0;
        DAQR_ENSURE(daqr_parse_zstd_dict_header(raw, raw_len, &content_off), DAQR_ERROR_INVALID); // D7..D9, D12
        d->content_off = content_off;
        d->content_len = raw_len - content_off;
        // Prepend Magic_Number (0xEC30A437) + Dictionary_ID (1) for libzstd
        uint8_t *full = (uint8_t *)daqr_malloc(8 + raw_len);
        if (!full) return DAQR_ERROR_OOM;
        daqr_store_u32le(full, 0xEC30A437u);
        daqr_store_u32le(full + 4, 1u);
        memcpy(full + 8, raw, raw_len);
        d->ddict = ZSTD_createDDict(full, 8 + raw_len);
        free(full);
        DAQR_ENSURE(d->ddict != NULL, DAQR_ERROR_INVALID);
    }
    d->has_entropy_tables = has_entropy_tables;
    d->raw = raw;
    d->raw_len = raw_len;
    return DAQR_OK;
}


// --- D11: Exact Zstandard sequence-offset checker for entropy-table dictionaries ---
typedef struct {
    uint8_t sym;
    uint8_t nbits;
    uint16_t base;
} daqr_fse_entry_t;

typedef struct {
    daqr_fse_entry_t *tbl; // size 1 << log
    unsigned log;
    bool valid;
} daqr_fse_table_t;

static void daqr_fse_free(daqr_fse_table_t *t) {
    free(t->tbl);
    *t = (daqr_fse_table_t){0};
}

static bool daqr_fse_build(daqr_fse_table_t *out, const int16_t *norm, unsigned max_sym, unsigned log) {
    daqr_fse_free(out);
    if (log > 9) return false;
    size_t sz = (size_t)1u << log;
    daqr_fse_entry_t *tbl = (daqr_fse_entry_t *)daqr_calloc(sz, sizeof(daqr_fse_entry_t));
    if (!tbl) return false;
    uint16_t next[64];
    size_t high = sz - 1;
    for (unsigned s = 0; s <= max_sym; s++) {
        if (norm[s] == -1) {
            tbl[high--].sym = (uint8_t)s;
            next[s] = 1;
        } else {
            next[s] = (uint16_t)norm[s];
        }
    }
    size_t step = (sz >> 1) + (sz >> 3) + 3;
    size_t mask = sz - 1;
    size_t pos = 0;
    for (unsigned s = 0; s <= max_sym; s++) {
        for (int i = 0; i < norm[s]; i++) {
            tbl[pos].sym = (uint8_t)s;
            do { pos = (pos + step) & mask; } while (pos > high);
        }
    }
    if (pos != 0) { free(tbl); return false; }
    for (size_t i = 0; i < sz; i++) {
        uint8_t sym = tbl[i].sym;
        uint16_t ns = next[sym]++;
        unsigned nb = log;
        // Compute exact nb = log - floor(log2(ns))
        unsigned hb = 0;
        { uint16_t t = ns; while (t > 1) { t >>= 1; hb++; } }
        nb = log - hb;
        tbl[i].nbits = (uint8_t)nb;
        tbl[i].base = (uint16_t)((ns << nb) - sz);
    }
    out->tbl = tbl;
    out->log = log;
    out->valid = true;
    return true;
}

static bool daqr_fse_build_rle(daqr_fse_table_t *out, uint8_t sym) {
    daqr_fse_free(out);
    out->tbl = (daqr_fse_entry_t *)daqr_calloc(1, sizeof(daqr_fse_entry_t));
    if (!out->tbl) return false;
    out->tbl[0].sym = sym;
    out->tbl[0].nbits = 0;
    out->tbl[0].base = 0;
    out->log = 0;
    out->valid = true;
    return true;
}

static bool daqr_fse_read(const uint8_t *p, size_t len, size_t *pos, unsigned max_sym, unsigned max_log, daqr_fse_table_t *out) {
    if (*pos >= len) return false;
    uint32_t bitbuf = 0;
    unsigned bitcnt = 0;
    size_t cur = *pos;
    bitbuf = p[cur++]; bitcnt = 8;
    unsigned acc_log = (bitbuf & 0xFu) + 5;
    bitbuf >>= 4; bitcnt -= 4;
    if (acc_log > max_log) return false;

    int16_t norm[64];
    memset(norm, 0, sizeof(norm));
    int remaining = (1 << acc_log) + 1;
    int threshold = 1 << acc_log;
    unsigned nb_bits = acc_log + 1;
    unsigned sym = 0;
    bool prev0 = false;

    while (remaining > 1 && sym <= max_sym) {
        if (prev0) {
            while (1) {
                while (bitcnt < 2 && cur < len) { bitbuf |= (uint32_t)p[cur++] << bitcnt; bitcnt += 8; }
                if (bitcnt < 2) return false;
                unsigned rep = bitbuf & 3u;
                bitbuf >>= 2; bitcnt -= 2;
                sym += rep;
                if (sym > max_sym + 1) return false;
                if (rep < 3) break;
            }
            prev0 = false;
            if (sym > max_sym) break;
        }
        while (bitcnt < nb_bits && cur < len) { bitbuf |= (uint32_t)p[cur++] << bitcnt; bitcnt += 8; }
        if (bitcnt < nb_bits - 1) return false;
        int max_val = 2 * threshold - 1 - remaining;
        int val = (int)(bitbuf & ((1u << (nb_bits - 1)) - 1u));
        if (val < max_val) {
            bitbuf >>= (nb_bits - 1); bitcnt -= (nb_bits - 1);
        } else {
            if (bitcnt < nb_bits) return false;
            val = (int)(bitbuf & ((1u << nb_bits) - 1u));
            bitbuf >>= nb_bits; bitcnt -= nb_bits;
            if (val >= threshold) val -= max_val;
        }
        int count = val - 1;
        norm[sym] = (int16_t)count;
        if (count == -1) remaining -= 1;
        else remaining -= count;
        if (remaining < 1) return false;
        prev0 = (count == 0);
        sym++;
        while (remaining < threshold) { nb_bits--; threshold >>= 1; }
    }
    if (remaining != 1) return false;
    cur -= (bitcnt / 8);
    *pos = cur;
    return daqr_fse_build(out, norm, max_sym, acc_log);
}

static bool daqr_fse_build_predef(daqr_fse_table_t *out, int which) {
    static const int16_t ll_def[36] = {
        4,3,2,2,2,2,2,2,2,2,2,2,2,1,1,1,2,2,2,2,2,2,2,2,2,3,2,1,1,1,1,1,-1,-1,-1,-1
    };
    static const int16_t of_def[29] = {
        1,1,1,1,1,1,2,2,2,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,-1,-1,-1,-1,-1
    };
    static const int16_t ml_def[53] = {
        1,4,3,2,2,2,2,2,2,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,
        1,1,1,1,1,1,1,1,1,1,1,1,1,1,-1,-1,-1,-1,-1,-1,-1
    };
    if (which == 0) return daqr_fse_build(out, ll_def, 35, 6);
    if (which == 1) return daqr_fse_build(out, of_def, 28, 5);
    return daqr_fse_build(out, ml_def, 52, 6);
}

typedef struct {
    const uint8_t *p;
    size_t byte_pos; // index of next unread byte (counting down from end)
    uint64_t buf;
    unsigned bits;
} daqr_revbits_t;

static bool daqr_revbits_init(daqr_revbits_t *rb, const uint8_t *p, size_t len) {
    if (len == 0) return false;
    uint8_t last = p[len - 1];
    if (last == 0) return false;
    unsigned hb = 7;
    while (((last >> hb) & 1u) == 0) hb--;
    rb->p = p;
    rb->byte_pos = len - 1;
    rb->buf = (uint64_t)(last & ((1u << hb) - 1u));
    rb->bits = hb;
    return true;
}

static bool daqr_revbits_read(daqr_revbits_t *rb, unsigned n, uint32_t *out) {
    if (n == 0) { *out = 0; return true; }
    while (rb->bits < n && rb->byte_pos > 0) {
        rb->buf = (rb->buf << 8) | rb->p[--rb->byte_pos];
        rb->bits += 8;
    }
    if (rb->bits < n) return false;
    rb->bits -= n;
    *out = (uint32_t)((rb->buf >> rb->bits) & ((UINT64_C(1) << n) - 1u));
    return true;
}

// Verify D11: no sequence match reaches before dict->content
static daqr_error_t daqr_zstd_check_dict_reach(const uint8_t *cdata, size_t clen, const daqr_dict_t *dict) {
    static const uint32_t ll_base[36] = {
        0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,18,20,22,24,28,32,40,48,64,
        128,256,512,1024,2048,4096,8192,16384,32768,65536
    };
    static const uint8_t ll_eb[36] = {
        0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1,1,1,1,2,2,3,3,4,6,7,8,9,10,11,12,13,14,15,16
    };
    static const uint32_t ml_base[53] = {
        3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,
        35,37,39,41,43,47,51,59,67,83,99,131,259,515,1027,2051,4099,8195,16387,32771,65539
    };
    static const uint8_t ml_eb[53] = {
        0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
        1,1,1,1,2,2,3,3,4,4,5,7,8,9,10,11,12,13,14,15,16
    };

    daqr_fse_table_t ll_t = {0}, of_t = {0}, ml_t = {0};
    daqr_error_t err = DAQR_OK;

    // Initialize FSE tables & repeat offsets from dictionary entropy_tables
    size_t dpos = 0;
    uint8_t hhdr = dict->raw[dpos++];
    dpos += (hhdr < 128) ? (size_t)hhdr : (size_t)((hhdr - 127 + 1) / 2);
    if (!daqr_fse_read(dict->raw, dict->raw_len, &dpos, 31, 8, &of_t) ||
        !daqr_fse_read(dict->raw, dict->raw_len, &dpos, 52, 9, &ml_t) ||
        !daqr_fse_read(dict->raw, dict->raw_len, &dpos, 35, 9, &ll_t)) {
        err = DAQR_ERROR_INVALID; goto cleanup;
    }
    uint32_t rep[3];
    for (int i = 0; i < 3; i++) rep[i] = daqr_load_u32le(dict->raw + dpos + i * 4);

    uint64_t out_pos = 0;
    size_t pos = 0;
    while (pos < clen) {
        uint32_t hdr = (uint32_t)cdata[pos] | ((uint32_t)cdata[pos + 1] << 8) | ((uint32_t)cdata[pos + 2] << 16);
        pos += 3;
        uint32_t btype = (hdr >> 1) & 3u;
        uint32_t bsize = hdr >> 3;
        if (btype == 0) { out_pos += bsize; pos += bsize; continue; }
        if (btype == 1) { out_pos += bsize; pos += 1; continue; }
        // Compressed_Block
        const uint8_t *blk = cdata + pos;
        size_t blen = bsize;
        pos += bsize;
        size_t bp = 0;
        DAQR_ENSURE_GOTO(bp < blen, DAQR_ERROR_INVALID, cleanup);

        // 1. Literals section header
        uint8_t lb0 = blk[bp];
        uint32_t ltype = lb0 & 3u;
        uint32_t sf = (lb0 >> 2) & 3u;
        uint32_t lit_regen = 0, lit_comp = 0;
        if (ltype == 0 || ltype == 1) {
            if (sf == 0 || sf == 2) { lit_regen = lb0 >> 3; bp += 1; }
            else if (sf == 1) { DAQR_ENSURE_GOTO(bp + 2 <= blen, DAQR_ERROR_INVALID, cleanup); lit_regen = (lb0 >> 4) | ((uint32_t)blk[bp+1] << 4); bp += 2; }
            else { DAQR_ENSURE_GOTO(bp + 3 <= blen, DAQR_ERROR_INVALID, cleanup); lit_regen = (lb0 >> 4) | ((uint32_t)blk[bp+1] << 4) | ((uint32_t)blk[bp+2] << 12); bp += 3; }
            lit_comp = (ltype == 1) ? 1 : lit_regen;
        } else {
            if (sf == 0 || sf == 1) {
                DAQR_ENSURE_GOTO(bp + 3 <= blen, DAQR_ERROR_INVALID, cleanup);
                uint32_t v = (uint32_t)blk[bp] | ((uint32_t)blk[bp+1] << 8) | ((uint32_t)blk[bp+2] << 16);
                lit_regen = (v >> 4) & 0x3FFu; lit_comp = (v >> 14) & 0x3FFu; bp += 3;
            } else if (sf == 2) {
                DAQR_ENSURE_GOTO(bp + 4 <= blen, DAQR_ERROR_INVALID, cleanup);
                uint32_t v = daqr_load_u32le(blk + bp);
                lit_regen = (v >> 4) & 0x3FFFu; lit_comp = (v >> 18) & 0x3FFFu; bp += 4;
            } else {
                DAQR_ENSURE_GOTO(bp + 5 <= blen, DAQR_ERROR_INVALID, cleanup);
                uint64_t v = (uint64_t)daqr_load_u32le(blk + bp) | ((uint64_t)blk[bp+4] << 32);
                lit_regen = (uint32_t)((v >> 4) & 0x3FFFFu); lit_comp = (uint32_t)((v >> 22) & 0x3FFFFu); bp += 5;
            }
        }
        DAQR_ENSURE_GOTO(lit_comp <= blen - bp, DAQR_ERROR_INVALID, cleanup);
        bp += lit_comp;

        // 2. Sequences section header
        DAQR_ENSURE_GOTO(bp < blen, DAQR_ERROR_INVALID, cleanup);
        uint32_t nb_seq = blk[bp++];
        if (nb_seq == 0) { out_pos += lit_regen; continue; }
        if (nb_seq >= 128 && nb_seq < 255) {
            DAQR_ENSURE_GOTO(bp < blen, DAQR_ERROR_INVALID, cleanup);
            nb_seq = ((nb_seq - 128) << 8) + blk[bp++];
        } else if (nb_seq == 255) {
            DAQR_ENSURE_GOTO(bp + 2 <= blen, DAQR_ERROR_INVALID, cleanup);
            nb_seq = (uint32_t)blk[bp] + ((uint32_t)blk[bp+1] << 8) + 0x7F00u;
            bp += 2;
        }
        DAQR_ENSURE_GOTO(bp < blen, DAQR_ERROR_INVALID, cleanup);
        uint8_t modes = blk[bp++];
        DAQR_ENSURE_GOTO((modes & 3u) == 0, DAQR_ERROR_INVALID, cleanup);
        uint8_t m_ll = modes >> 6, m_of = (modes >> 4) & 3u, m_ml = (modes >> 2) & 3u;

        // Load LL, OF, ML tables
        if (m_ll == 0) { DAQR_ENSURE_GOTO(daqr_fse_build_predef(&ll_t, 0), DAQR_ERROR_INVALID, cleanup); }
        else if (m_ll == 1) { DAQR_ENSURE_GOTO(bp < blen && daqr_fse_build_rle(&ll_t, blk[bp++]), DAQR_ERROR_INVALID, cleanup); }
        else if (m_ll == 2) { DAQR_ENSURE_GOTO(daqr_fse_read(blk, blen, &bp, 35, 9, &ll_t), DAQR_ERROR_INVALID, cleanup); }
        else { DAQR_ENSURE_GOTO(ll_t.valid, DAQR_ERROR_INVALID, cleanup); }

        if (m_of == 0) { DAQR_ENSURE_GOTO(daqr_fse_build_predef(&of_t, 1), DAQR_ERROR_INVALID, cleanup); }
        else if (m_of == 1) { DAQR_ENSURE_GOTO(bp < blen && daqr_fse_build_rle(&of_t, blk[bp++]), DAQR_ERROR_INVALID, cleanup); }
        else if (m_of == 2) { DAQR_ENSURE_GOTO(daqr_fse_read(blk, blen, &bp, 31, 8, &of_t), DAQR_ERROR_INVALID, cleanup); }
        else { DAQR_ENSURE_GOTO(of_t.valid, DAQR_ERROR_INVALID, cleanup); }

        if (m_ml == 0) { DAQR_ENSURE_GOTO(daqr_fse_build_predef(&ml_t, 2), DAQR_ERROR_INVALID, cleanup); }
        else if (m_ml == 1) { DAQR_ENSURE_GOTO(bp < blen && daqr_fse_build_rle(&ml_t, blk[bp++]), DAQR_ERROR_INVALID, cleanup); }
        else if (m_ml == 2) { DAQR_ENSURE_GOTO(daqr_fse_read(blk, blen, &bp, 52, 9, &ml_t), DAQR_ERROR_INVALID, cleanup); }
        else { DAQR_ENSURE_GOTO(ml_t.valid, DAQR_ERROR_INVALID, cleanup); }

        // 3. Walk backward bitstream and check every match offset against out_pos + dict->content_len
        daqr_revbits_t rb;
        DAQR_ENSURE_GOTO(daqr_revbits_init(&rb, blk + bp, blen - bp), DAQR_ERROR_INVALID, cleanup);
        uint32_t s_ll = 0, s_of = 0, s_ml = 0;
        DAQR_ENSURE_GOTO(daqr_revbits_read(&rb, ll_t.log, &s_ll) &&
                         daqr_revbits_read(&rb, of_t.log, &s_of) &&
                         daqr_revbits_read(&rb, ml_t.log, &s_ml), DAQR_ERROR_INVALID, cleanup);

        uint32_t lit_used = 0;
        for (uint32_t si = 0; si < nb_seq; si++) {
            uint8_t c_of = of_t.tbl[s_of].sym;
            uint8_t c_ml = ml_t.tbl[s_ml].sym;
            uint8_t c_ll = ll_t.tbl[s_ll].sym;
            DAQR_ENSURE_GOTO(c_of <= 31 && c_ml <= 52 && c_ll <= 35, DAQR_ERROR_INVALID, cleanup);
            uint32_t eb_of = 0, eb_ml = 0, eb_ll = 0;
            DAQR_ENSURE_GOTO(daqr_revbits_read(&rb, c_of, &eb_of) &&
                             daqr_revbits_read(&rb, ml_eb[c_ml], &eb_ml) &&
                             daqr_revbits_read(&rb, ll_eb[c_ll], &eb_ll), DAQR_ERROR_INVALID, cleanup);
            uint32_t ll = ll_base[c_ll] + eb_ll;
            uint32_t ml = ml_base[c_ml] + eb_ml;
            uint32_t of_val = (UINT32_C(1) << c_of) + eb_of;
            uint32_t offset = 0;
            if (of_val > 3) {
                offset = of_val - 3;
                rep[2] = rep[1]; rep[1] = rep[0]; rep[0] = offset;
            } else {
                uint32_t idx = (of_val - 1) + (ll == 0 ? 1u : 0u);
                if (idx == 3) {
                    offset = rep[0] - 1;
                    DAQR_ENSURE_GOTO(offset != 0, DAQR_ERROR_INVALID, cleanup);
                    rep[2] = rep[1]; rep[1] = rep[0]; rep[0] = offset;
                } else {
                    offset = rep[idx];
                    if (idx == 2) { rep[2] = rep[1]; rep[1] = rep[0]; rep[0] = offset; }
                    else if (idx == 1) { rep[1] = rep[0]; rep[0] = offset; }
                }
            }
            lit_used += ll;
            out_pos += ll;
            // D11: match offset MUST NOT reach before dict->content!
            DAQR_ENSURE_GOTO((uint64_t)offset <= out_pos + (uint64_t)dict->content_len, DAQR_ERROR_INVALID, cleanup);
            out_pos += ml;

            if (si + 1 < nb_seq) {
                uint32_t add = 0;
                DAQR_ENSURE_GOTO(daqr_revbits_read(&rb, ll_t.tbl[s_ll].nbits, &add), DAQR_ERROR_INVALID, cleanup);
                s_ll = ll_t.tbl[s_ll].base + add;
                DAQR_ENSURE_GOTO(daqr_revbits_read(&rb, ml_t.tbl[s_ml].nbits, &add), DAQR_ERROR_INVALID, cleanup);
                s_ml = ml_t.tbl[s_ml].base + add;
                DAQR_ENSURE_GOTO(daqr_revbits_read(&rb, of_t.tbl[s_of].nbits, &add), DAQR_ERROR_INVALID, cleanup);
                s_of = of_t.tbl[s_of].base + add;
            }
        }
        if (lit_regen >= lit_used) out_pos += (lit_regen - lit_used);
    }

cleanup:
    daqr_fse_free(&ll_t);
    daqr_fse_free(&of_t);
    daqr_fse_free(&ml_t);
    return err;
}

// Decompress raw Zstandard blocks with Window_Descriptor and optional dictionary (C17..C23, D14..D16)
static daqr_error_t daqr_zstd_decompress(const uint8_t *cdata, size_t clen,
                                         uint8_t window_desc, uint64_t orig_size,
                                         const daqr_dict_t *dict,
                                         uint64_t max_window_bytes,
                                         uint8_t **out_buf) {
    uint64_t win_sz = daqr_zstd_window_size(window_desc);
    DAQR_ENSURE(win_sz <= max_window_bytes, DAQR_ERROR_RESOURCE); // C18
    uint64_t blk_max = win_sz < 131072 ? win_sz : 131072;
    DAQR_CHECK(daqr_validate_zstd_blocks(cdata, clen, blk_max));
    if (dict && dict->has_entropy_tables) {
        DAQR_CHECK(daqr_zstd_check_dict_reach(cdata, clen, dict));
    }
    DAQR_ENSURE(orig_size <= (uint64_t)SIZE_MAX, DAQR_ERROR_RESOURCE);

    // Synthesize minimal Zstd frame: Magic(4) + FHD(1) + Window_Desc(1) [+ DictID(4) if fullDict] + cdata
    bool use_dict_id = (dict && dict->has_entropy_tables);
    size_t hdr_sz = use_dict_id ? 10 : 6;
    size_t frame_sz;
    DAQR_ENSURE(daqr_add_sz(hdr_sz, clen, &frame_sz), DAQR_ERROR_RESOURCE);
    uint8_t *frame = (uint8_t *)daqr_malloc(frame_sz);
    if (!frame) return DAQR_ERROR_OOM;
    daqr_store_u32le(frame, 0xFD2FB528u);
    frame[4] = use_dict_id ? 0x03u : 0x00u; // Single_Segment=0, Checksum=0, DictID_Flag=3(4B) or 0
    frame[5] = window_desc;
    if (use_dict_id) daqr_store_u32le(frame + 6, 1u);
    memcpy(frame + hdr_sz, cdata, clen);

    uint8_t *out = (uint8_t *)daqr_malloc((size_t)orig_size);
    if (!out) { free(frame); return DAQR_ERROR_OOM; }

    ZSTD_DCtx *dctx = ZSTD_createDCtx();
    if (!dctx) { free(out); free(frame); return DAQR_ERROR_OOM; }
    // Allow up to max_window_bytes (log2)
    unsigned wlog = 27;
    while (wlog < 31 && (UINT64_C(1) << wlog) < max_window_bytes) wlog++;
    ZSTD_DCtx_setParameter(dctx, ZSTD_d_windowLogMax, (int)wlog);

    size_t res;
    if (dict && dict->has_entropy_tables) {
        res = ZSTD_decompress_usingDDict(dctx, out, (size_t)orig_size, frame, frame_sz, dict->ddict);
    } else if (dict) {
        ZSTD_DCtx_refPrefix(dctx, dict->raw, dict->raw_len);
        res = ZSTD_decompressDCtx(dctx, out, (size_t)orig_size, frame, frame_sz);
    } else {
        res = ZSTD_decompressDCtx(dctx, out, (size_t)orig_size, frame, frame_sz);
    }
    ZSTD_freeDCtx(dctx);
    free(frame);
    if (ZSTD_isError(res) || (uint64_t)res != orig_size) {
        free(out);
        return DAQR_ERROR_INVALID; // D14, D15
    }
    *out_buf = out;
    return DAQR_OK;
}

// Decompress Patch instruction Zstd blocks with raw content prefix `source` (F40..F46)
static daqr_error_t daqr_zstd_patch(const uint8_t *source, size_t src_len,
                                    const uint8_t *patch, size_t patch_len,
                                    uint64_t patch_size, uint8_t **out_buf) {
    DAQR_CHECK(daqr_validate_zstd_blocks(patch, patch_len, 131072));
    DAQR_ENSURE(patch_size <= (uint64_t)SIZE_MAX, DAQR_ERROR_RESOURCE);

    // Choose Window_Descriptor >= max(src_len + patch_size, 1024)
    uint64_t total_reach = 0;
    DAQR_ENSURE(daqr_add_u64((uint64_t)src_len, patch_size, &total_reach), DAQR_ERROR_RESOURCE);
    unsigned wlog = 10;
    while (wlog < 31 && (UINT64_C(1) << wlog) < total_reach) wlog++;
    uint8_t wd = (uint8_t)((wlog - 10) << 3);

    size_t frame_sz;
    DAQR_ENSURE(daqr_add_sz(6, patch_len, &frame_sz), DAQR_ERROR_RESOURCE);
    uint8_t *frame = (uint8_t *)daqr_malloc(frame_sz);
    if (!frame) return DAQR_ERROR_OOM;
    daqr_store_u32le(frame, 0xFD2FB528u);
    frame[4] = 0x00u;
    frame[5] = wd;
    memcpy(frame + 6, patch, patch_len);

    uint8_t *out = (uint8_t *)daqr_malloc((size_t)patch_size);
    if (!out) { free(frame); return DAQR_ERROR_OOM; }

    ZSTD_DCtx *dctx = ZSTD_createDCtx();
    if (!dctx) { free(out); free(frame); return DAQR_ERROR_OOM; }
    ZSTD_DCtx_setParameter(dctx, ZSTD_d_windowLogMax, 31);
    if (src_len > 0) {
        ZSTD_DCtx_refPrefix(dctx, source, src_len);
    }
    size_t res = ZSTD_decompressDCtx(dctx, out, (size_t)patch_size, frame, frame_sz);
    ZSTD_freeDCtx(dctx);
    free(frame);
    if (ZSTD_isError(res) || (uint64_t)res != patch_size) {
        free(out);
        return DAQR_ERROR_INVALID; // F44..F46
    }
    *out_buf = out;
    return DAQR_OK;
}

////////////////////////////////////////////////////////////////////////////////
// 5. CBOR Parser, Extensible Metadata Validation, and EDN Printer /////////////
////////////////////////////////////////////////////////////////////////////////

static void daqr_cbor_free(daqr_cbor_t *v) {
    if (!v) return;
    switch (v->kind) {
        case DAQR_CBOR_BSTR:
        case DAQR_CBOR_TSTR:
            free(v->v.bytes.data);
            break;
        case DAQR_CBOR_ARRAY:
            for (size_t i = 0; i < v->v.arr.len; i++) daqr_cbor_free(&v->v.arr.items[i]);
            free(v->v.arr.items);
            break;
        case DAQR_CBOR_MAP:
            for (size_t i = 0; i < v->v.map.len; i++) {
                daqr_cbor_free(v->v.map.entries[i].key);
                daqr_cbor_free(v->v.map.entries[i].val);
                free(v->v.map.entries[i].key);
                free(v->v.map.entries[i].val);
            }
            free(v->v.map.entries);
            break;
        case DAQR_CBOR_TAG:
            daqr_cbor_free(v->v.tag.item);
            free(v->v.tag.item);
            break;
        default:
            break;
    }
    *v = (daqr_cbor_t){0};
}

static bool daqr_cbor_equal(const daqr_cbor_t *a, const daqr_cbor_t *b) {
    if (!a || !b) return a == b;
    if (a->kind != b->kind) return false;
    switch (a->kind) {
        case DAQR_CBOR_UINT:
        case DAQR_CBOR_NINT:
        case DAQR_CBOR_SIMPLE:
            return a->v.u == b->v.u;
        case DAQR_CBOR_BOOL:
            return a->v.b == b->v.b;
        case DAQR_CBOR_NULL:
        case DAQR_CBOR_UNDEF:
            return true;
        case DAQR_CBOR_FLOAT: {
            if (isnan(a->v.flt.f) && isnan(b->v.flt.f)) return true;
            uint64_t ba, bb;
            memcpy(&ba, &a->v.flt.f, 8);
            memcpy(&bb, &b->v.flt.f, 8);
            return ba == bb;
        }
        case DAQR_CBOR_BSTR:
        case DAQR_CBOR_TSTR:
            return a->v.bytes.len == b->v.bytes.len &&
                   (a->v.bytes.len == 0 || memcmp(a->v.bytes.data, b->v.bytes.data, a->v.bytes.len) == 0);
        case DAQR_CBOR_TAG:
            return a->v.tag.tag == b->v.tag.tag && daqr_cbor_equal(a->v.tag.item, b->v.tag.item);
        case DAQR_CBOR_ARRAY:
            if (a->v.arr.len != b->v.arr.len) return false;
            for (size_t i = 0; i < a->v.arr.len; i++) {
                if (!daqr_cbor_equal(&a->v.arr.items[i], &b->v.arr.items[i])) return false;
            }
            return true;
        case DAQR_CBOR_MAP:
            if (a->v.map.len != b->v.map.len) return false;
            for (size_t i = 0; i < a->v.map.len; i++) {
                bool found = false;
                for (size_t j = 0; j < b->v.map.len; j++) {
                    if (daqr_cbor_equal(a->v.map.entries[i].key, b->v.map.entries[j].key)) {
                        if (!daqr_cbor_equal(a->v.map.entries[i].val, b->v.map.entries[j].val)) return false;
                        found = true;
                        break;
                    }
                }
                if (!found) return false;
            }
            return true;
    }
    return false;
}

static daqr_error_t daqr_cbor_clone(const daqr_cbor_t *src, daqr_cbor_t *dst) {
    *dst = (daqr_cbor_t){0};
    dst->kind = src->kind;
    switch (src->kind) {
        case DAQR_CBOR_UINT:
        case DAQR_CBOR_NINT:
        case DAQR_CBOR_SIMPLE:
            dst->v.u = src->v.u;
            return DAQR_OK;
        case DAQR_CBOR_BOOL:
            dst->v.b = src->v.b;
            return DAQR_OK;
        case DAQR_CBOR_NULL:
        case DAQR_CBOR_UNDEF:
            return DAQR_OK;
        case DAQR_CBOR_FLOAT:
            dst->v.flt = src->v.flt;
            return DAQR_OK;
        case DAQR_CBOR_BSTR:
        case DAQR_CBOR_TSTR:
            dst->v.bytes.data = (uint8_t *)daqr_malloc(src->v.bytes.len + 1);
            if (!dst->v.bytes.data) return DAQR_ERROR_OOM;
            if (src->v.bytes.len) memcpy(dst->v.bytes.data, src->v.bytes.data, src->v.bytes.len);
            dst->v.bytes.data[src->v.bytes.len] = 0;
            dst->v.bytes.len = src->v.bytes.len;
            return DAQR_OK;
        case DAQR_CBOR_TAG:
            dst->v.tag.tag = src->v.tag.tag;
            dst->v.tag.item = (daqr_cbor_t *)daqr_calloc(1, sizeof(daqr_cbor_t));
            if (!dst->v.tag.item) return DAQR_ERROR_OOM;
            return daqr_cbor_clone(src->v.tag.item, dst->v.tag.item);
        case DAQR_CBOR_ARRAY:
            if (src->v.arr.len == 0) return DAQR_OK;
            dst->v.arr.items = (daqr_cbor_t *)daqr_calloc(src->v.arr.len, sizeof(daqr_cbor_t));
            if (!dst->v.arr.items) return DAQR_ERROR_OOM;
            dst->v.arr.cap = src->v.arr.len;
            for (size_t i = 0; i < src->v.arr.len; i++) {
                daqr_error_t e = daqr_cbor_clone(&src->v.arr.items[i], &dst->v.arr.items[i]);
                if (e != DAQR_OK) { dst->v.arr.len = i; daqr_cbor_free(dst); return e; }
                dst->v.arr.len = i + 1;
            }
            return DAQR_OK;
        case DAQR_CBOR_MAP:
            if (src->v.map.len == 0) return DAQR_OK;
            dst->v.map.entries = (daqr_cbor_kv_t *)daqr_calloc(src->v.map.len, sizeof(daqr_cbor_kv_t));
            if (!dst->v.map.entries) return DAQR_ERROR_OOM;
            dst->v.map.cap = src->v.map.len;
            for (size_t i = 0; i < src->v.map.len; i++) {
                dst->v.map.entries[i].key = (daqr_cbor_t *)daqr_calloc(1, sizeof(daqr_cbor_t));
                dst->v.map.entries[i].val = (daqr_cbor_t *)daqr_calloc(1, sizeof(daqr_cbor_t));
                if (!dst->v.map.entries[i].key || !dst->v.map.entries[i].val) {
                    dst->v.map.len = i + 1; daqr_cbor_free(dst); return DAQR_ERROR_OOM;
                }
                daqr_error_t e = daqr_cbor_clone(src->v.map.entries[i].key, dst->v.map.entries[i].key);
                if (e == DAQR_OK) e = daqr_cbor_clone(src->v.map.entries[i].val, dst->v.map.entries[i].val);
                if (e != DAQR_OK) { dst->v.map.len = i + 1; daqr_cbor_free(dst); return e; }
                dst->v.map.len = i + 1;
            }
            return DAQR_OK;
    }
    return DAQR_OK;
}

static bool daqr_cbor_as_i64(const daqr_cbor_t *v, int64_t *out) {
    if (v->kind == DAQR_CBOR_UINT) {
        if (v->v.u > (uint64_t)INT64_MAX) return false;
        *out = (int64_t)v->v.u;
        return true;
    }
    if (v->kind == DAQR_CBOR_NINT) {
        if (v->v.u > (uint64_t)INT64_MAX) return false;
        *out = -1 - (int64_t)v->v.u;
        return true;
    }
    return false;
}

static const daqr_cbor_t *daqr_cbor_map_get_int(const daqr_cbor_t *m, int64_t k) {
    if (!m || m->kind != DAQR_CBOR_MAP) return NULL;
    for (size_t i = 0; i < m->v.map.len; i++) {
        int64_t mk;
        if (daqr_cbor_as_i64(m->v.map.entries[i].key, &mk) && mk == k) return m->v.map.entries[i].val;
    }
    return NULL;
}

static daqr_error_t daqr_cbor_map_set(daqr_cbor_t *m, const daqr_cbor_t *key, const daqr_cbor_t *val) {
    for (size_t i = 0; i < m->v.map.len; i++) {
        if (daqr_cbor_equal(m->v.map.entries[i].key, key)) {
            daqr_cbor_t nv = {0};
            DAQR_CHECK(daqr_cbor_clone(val, &nv));
            daqr_cbor_free(m->v.map.entries[i].val);
            *m->v.map.entries[i].val = nv;
            return DAQR_OK;
        }
    }
    if (m->v.map.len == m->v.map.cap) {
        size_t ncap = m->v.map.cap ? m->v.map.cap * 2 : 8;
        daqr_cbor_kv_t *ne = (daqr_cbor_kv_t *)daqr_realloc_array(m->v.map.entries, ncap, sizeof(daqr_cbor_kv_t));
        if (!ne) return DAQR_ERROR_OOM;
        m->v.map.entries = ne;
        m->v.map.cap = ncap;
    }
    daqr_cbor_t *nk = (daqr_cbor_t *)daqr_calloc(1, sizeof(daqr_cbor_t));
    daqr_cbor_t *nv = (daqr_cbor_t *)daqr_calloc(1, sizeof(daqr_cbor_t));
    if (!nk || !nv) { free(nk); free(nv); return DAQR_ERROR_OOM; }
    daqr_error_t e = daqr_cbor_clone(key, nk);
    if (e == DAQR_OK) e = daqr_cbor_clone(val, nv);
    if (e != DAQR_OK) { daqr_cbor_free(nk); daqr_cbor_free(nv); free(nk); free(nv); return e; }
    m->v.map.entries[m->v.map.len].key = nk;
    m->v.map.entries[m->v.map.len].val = nv;
    m->v.map.len++;
    return DAQR_OK;
}

static double daqr_half_to_double(uint16_t h) {
    int sign = (h >> 15) & 1;
    int exp = (h >> 10) & 31;
    int mant = h & 1023;
    double val;
    if (exp == 0) val = ldexp((double)mant, -24);
    else if (exp == 31) val = (mant == 0) ? INFINITY : NAN;
    else val = ldexp((double)(mant + 1024), exp - 25);
    return sign ? -val : val;
}

static bool daqr_cbor_read_arg(daqr_reader_t *r, uint8_t ai, uint64_t *out) {
    if (ai < 24) { *out = ai; return true; }
    if (ai == 24) { uint8_t v; if (!daqr_read_u8(r, &v)) return false; *out = v; return true; }
    if (ai == 25) {
        if (r->len - r->pos < 2) return false;
        *out = ((uint64_t)r->p[r->pos] << 8) | r->p[r->pos + 1];
        r->pos += 2;
        return true;
    }
    if (ai == 26) {
        if (r->len - r->pos < 4) return false;
        *out = daqr_load_u32be(r->p + r->pos);
        r->pos += 4;
        return true;
    }
    if (ai == 27) {
        if (r->len - r->pos < 8) return false;
        *out = daqr_load_u64be(r->p + r->pos);
        r->pos += 8;
        return true;
    }
    return false;
}

static daqr_error_t daqr_cbor_parse_item(daqr_reader_t *r, daqr_cbor_t *out, uint64_t depth, uint64_t max_depth) {
    *out = (daqr_cbor_t){0};
    uint8_t ib;
    DAQR_ENSURE(daqr_read_u8(r, &ib), DAQR_ERROR_INVALID);
    uint8_t mt = ib >> 5;
    uint8_t ai = ib & 31u;

    if (mt == 0 || mt == 1) {
        uint64_t arg;
        DAQR_ENSURE(daqr_cbor_read_arg(r, ai, &arg), DAQR_ERROR_INVALID);
        out->kind = (mt == 0) ? DAQR_CBOR_UINT : DAQR_CBOR_NINT;
        out->v.u = arg;
        return DAQR_OK;
    }
    if (mt == 2 || mt == 3) {
        out->kind = (mt == 2) ? DAQR_CBOR_BSTR : DAQR_CBOR_TSTR;
        if (ai == 31) {
            // Indefinite-length string: concatenate definite chunks of same major type
            uint8_t *buf = NULL;
            size_t len = 0, cap = 0;
            for (;;) {
                uint8_t cb;
                if (!daqr_read_u8(r, &cb)) { free(buf); return DAQR_ERROR_INVALID; }
                if (cb == 0xFF) break;
                if ((cb >> 5) != mt || (cb & 31u) == 31) { free(buf); return DAQR_ERROR_INVALID; }
                uint64_t clen;
                if (!daqr_cbor_read_arg(r, cb & 31u, &clen) || clen > (uint64_t)(r->len - r->pos)) {
                    free(buf); return DAQR_ERROR_INVALID;
                }
                const uint8_t *cp;
                daqr_read_bytes(r, &cp, (size_t)clen);
                if (mt == 3 && !daqr_validate_utf8_or_wtf8(cp, (size_t)clen, false, NULL)) {
                    free(buf); return DAQR_ERROR_INVALID;
                }
                size_t nlen;
                if (!daqr_add_sz(len, (size_t)clen, &nlen) || nlen + 1 < nlen) {
                    free(buf); return DAQR_ERROR_RESOURCE;
                }
                if (nlen + 1 > cap) {
                    size_t ncap = cap ? cap * 2 : 32;
                    while (ncap < nlen + 1) ncap *= 2;
                    uint8_t *nb = (uint8_t *)realloc(buf, ncap);
                    if (!nb) { free(buf); return DAQR_ERROR_OOM; }
                    buf = nb; cap = ncap;
                }
                if (clen) memcpy(buf + len, cp, (size_t)clen);
                len = nlen;
            }
            if (!buf) { buf = (uint8_t *)daqr_malloc(1); if (!buf) return DAQR_ERROR_OOM; }
            buf[len] = 0;
            out->v.bytes.data = buf;
            out->v.bytes.len = len;
            return DAQR_OK;
        }
        uint64_t slen;
        DAQR_ENSURE(daqr_cbor_read_arg(r, ai, &slen), DAQR_ERROR_INVALID);
        DAQR_ENSURE(slen <= (uint64_t)(r->len - r->pos), DAQR_ERROR_INVALID);
        const uint8_t *sp;
        daqr_read_bytes(r, &sp, (size_t)slen);
        if (mt == 3) {
            DAQR_ENSURE(daqr_validate_utf8_or_wtf8(sp, (size_t)slen, false, NULL), DAQR_ERROR_INVALID);
        }
        out->v.bytes.data = (uint8_t *)daqr_malloc((size_t)slen + 1);
        if (!out->v.bytes.data) return DAQR_ERROR_OOM;
        if (slen) memcpy(out->v.bytes.data, sp, (size_t)slen);
        out->v.bytes.data[slen] = 0;
        out->v.bytes.len = (size_t)slen;
        return DAQR_OK;
    }
    if (mt == 4) {
        DAQR_ENSURE(depth < max_depth, DAQR_ERROR_RESOURCE); // G9
        out->kind = DAQR_CBOR_ARRAY;
        if (ai == 31) {
            for (;;) {
                DAQR_ENSURE(r->pos < r->len, DAQR_ERROR_INVALID);
                if (r->p[r->pos] == 0xFF) { r->pos++; break; }
                if (out->v.arr.len == out->v.arr.cap) {
                    size_t ncap = out->v.arr.cap ? out->v.arr.cap * 2 : 8;
                    daqr_cbor_t *ni = (daqr_cbor_t *)daqr_realloc_array(out->v.arr.items, ncap, sizeof(daqr_cbor_t));
                    if (!ni) { daqr_cbor_free(out); return DAQR_ERROR_OOM; }
                    out->v.arr.items = ni; out->v.arr.cap = ncap;
                }
                daqr_error_t e = daqr_cbor_parse_item(r, &out->v.arr.items[out->v.arr.len], depth + 1, max_depth);
                if (e != DAQR_OK) { daqr_cbor_free(out); return e; }
                out->v.arr.len++;
            }
            return DAQR_OK;
        }
        uint64_t cnt;
        DAQR_ENSURE(daqr_cbor_read_arg(r, ai, &cnt), DAQR_ERROR_INVALID);
        DAQR_ENSURE(cnt <= (uint64_t)(r->len - r->pos), DAQR_ERROR_INVALID); // Each item >= 1 byte
        if (cnt > 0) {
            out->v.arr.items = (daqr_cbor_t *)daqr_calloc((size_t)cnt, sizeof(daqr_cbor_t));
            if (!out->v.arr.items) return DAQR_ERROR_OOM;
            out->v.arr.cap = (size_t)cnt;
            for (uint64_t i = 0; i < cnt; i++) {
                daqr_error_t e = daqr_cbor_parse_item(r, &out->v.arr.items[i], depth + 1, max_depth);
                if (e != DAQR_OK) { out->v.arr.len = (size_t)i; daqr_cbor_free(out); return e; }
                out->v.arr.len = (size_t)i + 1;
            }
        }
        return DAQR_OK;
    }
    if (mt == 5) {
        DAQR_ENSURE(depth < max_depth, DAQR_ERROR_RESOURCE); // G9
        out->kind = DAQR_CBOR_MAP;
        bool indef = (ai == 31);
        uint64_t cnt = 0;
        if (!indef) {
            DAQR_ENSURE(daqr_cbor_read_arg(r, ai, &cnt), DAQR_ERROR_INVALID);
            DAQR_ENSURE(cnt <= (uint64_t)((r->len - r->pos) / 2), DAQR_ERROR_INVALID);
            if (cnt > 0) {
                out->v.map.entries = (daqr_cbor_kv_t *)daqr_calloc((size_t)cnt, sizeof(daqr_cbor_kv_t));
                if (!out->v.map.entries) return DAQR_ERROR_OOM;
                out->v.map.cap = (size_t)cnt;
            }
        }
        for (uint64_t i = 0; indef || i < cnt; i++) {
            if (indef) {
                DAQR_ENSURE(r->pos < r->len, DAQR_ERROR_INVALID);
                if (r->p[r->pos] == 0xFF) { r->pos++; break; }
                if (out->v.map.len == out->v.map.cap) {
                    size_t ncap = out->v.map.cap ? out->v.map.cap * 2 : 8;
                    daqr_cbor_kv_t *ne = (daqr_cbor_kv_t *)daqr_realloc_array(out->v.map.entries, ncap, sizeof(daqr_cbor_kv_t));
                    if (!ne) { daqr_cbor_free(out); return DAQR_ERROR_OOM; }
                    out->v.map.entries = ne; out->v.map.cap = ncap;
                }
            }
            daqr_cbor_t *k = (daqr_cbor_t *)daqr_calloc(1, sizeof(daqr_cbor_t));
            daqr_cbor_t *v = (daqr_cbor_t *)daqr_calloc(1, sizeof(daqr_cbor_t));
            if (!k || !v) { free(k); free(v); daqr_cbor_free(out); return DAQR_ERROR_OOM; }
            daqr_error_t e = daqr_cbor_parse_item(r, k, depth + 1, max_depth);
            if (e == DAQR_OK) e = daqr_cbor_parse_item(r, v, depth + 1, max_depth);
            if (e != DAQR_OK) {
                daqr_cbor_free(k); daqr_cbor_free(v); free(k); free(v);
                daqr_cbor_free(out); return e;
            }
            // A4: no duplicate map keys
            for (size_t j = 0; j < out->v.map.len; j++) {
                if (daqr_cbor_equal(out->v.map.entries[j].key, k)) {
                    daqr_cbor_free(k); daqr_cbor_free(v); free(k); free(v);
                    daqr_cbor_free(out); return DAQR_ERROR_INVALID;
                }
            }
            out->v.map.entries[out->v.map.len].key = k;
            out->v.map.entries[out->v.map.len].val = v;
            out->v.map.len++;
        }
        return DAQR_OK;
    }
    if (mt == 6) {
        DAQR_ENSURE(depth < max_depth, DAQR_ERROR_RESOURCE); // G9
        uint64_t tag;
        DAQR_ENSURE(daqr_cbor_read_arg(r, ai, &tag), DAQR_ERROR_INVALID);
        out->kind = DAQR_CBOR_TAG;
        out->v.tag.tag = tag;
        out->v.tag.item = (daqr_cbor_t *)daqr_calloc(1, sizeof(daqr_cbor_t));
        if (!out->v.tag.item) return DAQR_ERROR_OOM;
        daqr_error_t e = daqr_cbor_parse_item(r, out->v.tag.item, depth + 1, max_depth);
        if (e != DAQR_OK) { daqr_cbor_free(out); return e; }
        return DAQR_OK;
    }
    // mt == 7: simple values & floats
    if (ai < 20) { out->kind = DAQR_CBOR_SIMPLE; out->v.u = ai; return DAQR_OK; }
    if (ai == 20) { out->kind = DAQR_CBOR_BOOL; out->v.b = false; return DAQR_OK; }
    if (ai == 21) { out->kind = DAQR_CBOR_BOOL; out->v.b = true; return DAQR_OK; }
    if (ai == 22) { out->kind = DAQR_CBOR_NULL; return DAQR_OK; }
    if (ai == 23) { out->kind = DAQR_CBOR_UNDEF; return DAQR_OK; }
    if (ai == 24) {
        uint8_t sv;
        DAQR_ENSURE(daqr_read_u8(r, &sv) && sv >= 32, DAQR_ERROR_INVALID); // RFC 8949: 0..31 invalid in 1-byte simple
        out->kind = DAQR_CBOR_SIMPLE; out->v.u = sv; return DAQR_OK;
    }
    if (ai == 25) {
        DAQR_ENSURE(r->len - r->pos >= 2, DAQR_ERROR_INVALID);
        uint16_t h = (uint16_t)(((uint16_t)r->p[r->pos] << 8) | r->p[r->pos + 1]);
        r->pos += 2;
        out->kind = DAQR_CBOR_FLOAT; out->v.flt.f = daqr_half_to_double(h); out->v.flt.bits = 16;
        return DAQR_OK;
    }
    if (ai == 26) {
        DAQR_ENSURE(r->len - r->pos >= 4, DAQR_ERROR_INVALID);
        uint32_t u = daqr_load_u32be(r->p + r->pos); r->pos += 4;
        float f; memcpy(&f, &u, 4);
        out->kind = DAQR_CBOR_FLOAT; out->v.flt.f = (double)f; out->v.flt.bits = 32;
        return DAQR_OK;
    }
    if (ai == 27) {
        DAQR_ENSURE(r->len - r->pos >= 8, DAQR_ERROR_INVALID);
        uint64_t u = daqr_load_u64be(r->p + r->pos); r->pos += 8;
        double d; memcpy(&d, &u, 8);
        out->kind = DAQR_CBOR_FLOAT; out->v.flt.f = d; out->v.flt.bits = 64;
        return DAQR_OK;
    }
    return DAQR_ERROR_INVALID;
}

static daqr_error_t daqr_cbor_parse(const uint8_t *data, size_t len, uint64_t max_depth, daqr_cbor_t *out) {
    daqr_reader_t r = { data, len, 0 };
    DAQR_CHECK(daqr_cbor_parse_item(&r, out, 0, max_depth));
    if (r.pos != r.len) { daqr_cbor_free(out); return DAQR_ERROR_INVALID; } // A3: no trailing bytes
    return DAQR_OK;
}

// --- Extensible metadata schema validation (A1..A53 + optional-metadata.bs) ---
static bool daqr_validate_aqr_text(const daqr_cbor_t *v, bool non_empty) {
    if (v->kind == DAQR_CBOR_TSTR) {
        return !non_empty || v->v.bytes.len > 0;
    }
    if (v->kind == DAQR_CBOR_BSTR) {
        return !non_empty || v->v.bytes.len > 0;
    }
    if (v->kind == DAQR_CBOR_TAG && v->v.tag.tag == 273 && v->v.tag.item->kind == DAQR_CBOR_BSTR) {
        const daqr_bytes_t *b = &v->v.tag.item->v.bytes;
        if (non_empty && b->len == 0) return false;
        bool has_surr = false;
        // A32, A33: valid WTF-8 AND NOT valid UTF-8 (must contain lone surrogate)
        if (!daqr_validate_utf8_or_wtf8(b->data, b->len, true, &has_surr)) return false;
        return has_surr;
    }
    return false;
}

static bool daqr_cbor_is_int(const daqr_cbor_t *v) {
    return v->kind == DAQR_CBOR_UINT || v->kind == DAQR_CBOR_NINT;
}

static bool daqr_validate_aqr_instant(const daqr_cbor_t *v) {
    if (daqr_cbor_is_int(v)) return true;
    if (v->kind == DAQR_CBOR_TAG && v->v.tag.tag >= 121 && v->v.tag.tag <= 126 &&
        daqr_cbor_is_int(v->v.tag.item)) return true;
    return false;
}

static bool daqr_validate_aqr_base_time(const daqr_cbor_t *v) {
    if (daqr_validate_aqr_instant(v)) return true;
    if (v->kind == DAQR_CBOR_TAG && v->v.tag.tag == 100 && daqr_cbor_is_int(v->v.tag.item)) return true;
    return false;
}

static bool daqr_validate_etime(const daqr_cbor_t *v, bool is_local) {
    if (v->kind != DAQR_CBOR_TAG || v->v.tag.tag != 1001 || v->v.tag.item->kind != DAQR_CBOR_MAP) return false;
    const daqr_cbor_t *m = v->v.tag.item;
    bool has_base = false;
    for (size_t i = 0; i < m->v.map.len; i++) {
        int64_t k;
        if (!daqr_cbor_as_i64(m->v.map.entries[i].key, &k)) continue;
        if (k == 1 || k == -3 || k == -6 || k == -9 || k == 4 || k == 5) has_base = true;
        if (is_local) {
            // A27: no Time Zone Hint (-10 or 10)
            if (k == -10 || k == 10) return false;
            // A28: timescale (-1, -13, 13) if present must be 0
            if (k == -1 || k == -13 || k == 13) {
                int64_t ts;
                if (!daqr_cbor_as_i64(m->v.map.entries[i].val, &ts) || ts != 0) return false;
            }
        }
    }
    return has_base;
}

static bool daqr_validate_aqr_time(const daqr_cbor_t *v) {
    if (daqr_validate_aqr_base_time(v)) return true;
    if (daqr_validate_etime(v, false)) return true;
    if (v->kind == DAQR_CBOR_ARRAY) {
        if (v->v.arr.len == 1) {
            return daqr_validate_aqr_base_time(&v->v.arr.items[0]) ||
                   daqr_validate_etime(&v->v.arr.items[0], true);
        }
        if (v->v.arr.len == 2) {
            int64_t tz;
            return daqr_validate_aqr_instant(&v->v.arr.items[0]) &&
                   daqr_cbor_as_i64(&v->v.arr.items[1], &tz) && tz >= -48 && tz <= 56; // A24, A25
        }
    }
    return false;
}

static bool daqr_validate_entry_extra(const daqr_cbor_t *e) {
    if (e->kind != DAQR_CBOR_MAP) return false;
    for (size_t i = 0; i < e->v.map.len; i++) {
        const daqr_cbor_t *k = e->v.map.entries[i].key;
        const daqr_cbor_t *v = e->v.map.entries[i].val;
        if (k->kind == DAQR_CBOR_TSTR) continue; // A21: extension key
        int64_t ki;
        if (!daqr_cbor_as_i64(k, &ki)) return false;
        switch (ki) {
            case -1: case -2: case -3: case -4: case -5: // timestamps (A9)
                if (!daqr_validate_aqr_time(v)) return false;
                break;
            case -6: // comment (A5)
                if (!daqr_validate_aqr_text(v, false)) return false;
                break;
            case -7: // link-group (A10)
                if (!daqr_cbor_is_int(v)) return false;
                break;
            case -9: // remaining-size (A54)
                if (v->kind != DAQR_CBOR_UINT) return false;
                break;
            case -10: // xattrs (A11, A39)
                if (v->kind != DAQR_CBOR_MAP) return false;
                for (size_t j = 0; j < v->v.map.len; j++) {
                    if (!daqr_validate_aqr_text(v->v.map.entries[j].key, true)) return false;
                    if (v->v.map.entries[j].val->kind != DAQR_CBOR_BSTR) return false;
                }
                break;
            case -50: // forks (A12, S1)
                if (v->kind != DAQR_CBOR_MAP) return false;
                for (size_t j = 0; j < v->v.map.len; j++) {
                    if (!daqr_validate_aqr_text(v->v.map.entries[j].key, true)) return false;
                    const daqr_cbor_t *fv = v->v.map.entries[j].val;
                    if (fv->kind != DAQR_CBOR_ARRAY || fv->v.arr.len != 3) return false;
                    if (fv->v.arr.items[0].kind != DAQR_CBOR_UINT ||
                        fv->v.arr.items[1].kind != DAQR_CBOR_UINT ||
                        fv->v.arr.items[2].kind != DAQR_CBOR_UINT) return false;
                }
                break;
            case -60: // win-link-type (A13)
                if (v->kind != DAQR_CBOR_UINT || v->v.u > 2) return false;
                break;
            case -61: // win-attrs (A14, A43)
                if (v->kind != DAQR_CBOR_UINT) return false;
                if ((v->v.u & ~(uint64_t)(0x1u | 0x2u | 0x4u | 0x20u | 0x100u | 0x2000u)) != 0) return false;
                break;
            case -70: // unix-mode (A15)
                if (v->kind != DAQR_CBOR_UINT || v->v.u > 4095) return false;
                break;
            case -71: case -72: // unix-uid, unix-gid (A16)
                if (v->kind != DAQR_CBOR_UINT) return false;
                break;
            case -73: case -74: // unix-uname, unix-gname (A17)
                if (!daqr_validate_aqr_text(v, false)) return false;
                break;
            case -80: // mac-flags (A18, A46)
                if (v->kind != DAQR_CBOR_UINT) return false;
                if ((v->v.u & ~(uint64_t)(0x1u | 0x2u | 0x4u | 0x8u | 0x8000u |
                                          0x10000u | 0x20000u | 0x40000u | 0x100000u)) != 0) return false;
                break;
            case -100: // zip-extras (A19)
                if (v->kind != DAQR_CBOR_MAP) return false;
                for (size_t j = 0; j < v->v.map.len; j++) {
                    int64_t zk;
                    if (!daqr_cbor_as_i64(v->v.map.entries[j].key, &zk) || zk < -65536 || zk > 65535) return false;
                    const daqr_cbor_t *zv = v->v.map.entries[j].val;
                    if (zv->kind != DAQR_CBOR_BSTR || zv->v.bytes.len > 65531) return false;
                }
                break;
            default:
                // A53: unrecognized integer keys are carried as-is
                break;
        }
    }
    return true;
}

static bool daqr_validate_ext_metadata(const daqr_cbor_t *m, uint64_t total_entries_plus_root) {
    if (m->kind != DAQR_CBOR_MAP) return false; // A1
    for (size_t i = 0; i < m->v.map.len; i++) {
        const daqr_cbor_t *k = m->v.map.entries[i].key;
        const daqr_cbor_t *v = m->v.map.entries[i].val;
        if (k->kind == DAQR_CBOR_TSTR) continue; // A21: extension key
        int64_t ki;
        if (!daqr_cbor_as_i64(k, &ki)) return false;
        switch (ki) {
            case -1: case -5: // archive-comment, archive-label (A5)
                if (!daqr_validate_aqr_text(v, false)) return false;
                break;
            case -2: // entry-extras (A6, S69)
                if (v->kind != DAQR_CBOR_ARRAY) return false;
                if ((uint64_t)v->v.arr.len > total_entries_plus_root) return false; // S69
                for (size_t j = 0; j < v->v.arr.len; j++) {
                    if (v->v.arr.items[j].kind == DAQR_CBOR_NULL) continue;
                    if (!daqr_validate_entry_extra(&v->v.arr.items[j])) return false;
                }
                break;
            case -3: // segment-status (A7)
                if (v->kind == DAQR_CBOR_BOOL) {
                    if (!v->v.b) return false; // Must be true, not false
                } else if (v->kind == DAQR_CBOR_MAP) {
                    for (size_t j = 0; j < v->v.map.len; j++) {
                        int64_t sk;
                        if (!daqr_cbor_as_i64(v->v.map.entries[j].key, &sk) || (sk != 0 && sk != 1)) return false;
                        if (v->v.map.entries[j].val->kind != DAQR_CBOR_UINT) return false;
                    }
                } else {
                    return false;
                }
                break;
            case -4: // journal (A8)
                if (v->kind != DAQR_CBOR_MAP) return false;
                for (size_t j = 0; j < v->v.map.len; j++) {
                    if (v->v.map.entries[j].key->kind != DAQR_CBOR_UINT) return false;
                    if (!daqr_validate_aqr_text(v->v.map.entries[j].val, false)) return false;
                }
                break;
            default:
                // A53: unrecognized integer keys are carried as-is
                break;
        }
    }
    return true;
}

// --- EDN Printer (compatible with conformance/tools/check.py) ---
static void daqr_edn_print_tstr(const uint8_t *s, size_t len, FILE *out) {
    fputc('"', out);
    for (size_t i = 0; i < len; i++) {
        uint8_t c = s[i];
        if (c == '"') fputs("\\\"", out);
        else if (c == '\\') fputs("\\\\", out);
        else if (c == '\n') fputs("\\n", out);
        else if (c == '\r') fputs("\\r", out);
        else if (c == '\t') fputs("\\t", out);
        else if (c < 0x20 || c == 0x7F) fprintf(out, "\\u%04x", (unsigned)c);
        else fputc((int)c, out);
    }
    fputc('"', out);
}

static void daqr_edn_print_bstr(const uint8_t *s, size_t len, FILE *out) {
    static const char hex[] = "0123456789abcdef";
    fputs("h'", out);
    for (size_t i = 0; i < len; i++) {
        fputc(hex[s[i] >> 4], out);
        fputc(hex[s[i] & 15], out);
    }
    fputc('\'', out);
}

static void daqr_edn_print_text(const daqr_text_t *t, FILE *out) {
    if (t->encoding == DAQR_TEXT_RAW) {
        daqr_edn_print_bstr(t->bytes, t->len, out);
    } else {
        bool has_surr = false;
        daqr_validate_utf8_or_wtf8(t->bytes, t->len, true, &has_surr);
        if (has_surr) {
            fputs("273(", out);
            daqr_edn_print_bstr(t->bytes, t->len, out);
            fputc(')', out);
        } else {
            daqr_edn_print_tstr(t->bytes, t->len, out);
        }
    }
}

static void daqr_edn_print_cbor(const daqr_cbor_t *v, FILE *out) {
    if (!v) { fputs("null", out); return; }
    switch (v->kind) {
        case DAQR_CBOR_UINT:
            fprintf(out, "%llu", (unsigned long long)v->v.u);
            break;
        case DAQR_CBOR_NINT:
            if (v->v.u <= (uint64_t)INT64_MAX) {
                fprintf(out, "%lld", (long long)(-1 - (int64_t)v->v.u));
            } else {
                // -1 - u for u > INT64_MAX: print exact decimal via 128-bit split
                uint64_t hi = (v->v.u + 1) / UINT64_C(1000000000);
                uint64_t lo = (v->v.u + 1) % UINT64_C(1000000000);
                if (v->v.u == UINT64_MAX) fputs("-18446744073709551616", out);
                else fprintf(out, "-%llu%09llu", (unsigned long long)hi, (unsigned long long)lo);
            }
            break;
        case DAQR_CBOR_BSTR:
            daqr_edn_print_bstr(v->v.bytes.data, v->v.bytes.len, out);
            break;
        case DAQR_CBOR_TSTR:
            daqr_edn_print_tstr(v->v.bytes.data, v->v.bytes.len, out);
            break;
        case DAQR_CBOR_BOOL:
            fputs(v->v.b ? "true" : "false", out);
            break;
        case DAQR_CBOR_NULL:
            fputs("null", out);
            break;
        case DAQR_CBOR_UNDEF:
            fputs("undefined", out);
            break;
        case DAQR_CBOR_SIMPLE:
            fprintf(out, "simple(%llu)", (unsigned long long)v->v.u);
            break;
        case DAQR_CBOR_FLOAT:
            if (isnan(v->v.flt.f)) fputs("NaN", out);
            else if (isinf(v->v.flt.f)) fputs(v->v.flt.f < 0 ? "-Infinity" : "Infinity", out);
            else {
                char buf[64];
                snprintf(buf, sizeof(buf), "%.17g", v->v.flt.f);
                fputs(buf, out);
                if (!strchr(buf, '.') && !strchr(buf, 'e') && !strchr(buf, 'E')) fputs(".0", out);
            }
            break;
        case DAQR_CBOR_TAG:
            fprintf(out, "%llu(", (unsigned long long)v->v.tag.tag);
            daqr_edn_print_cbor(v->v.tag.item, out);
            fputc(')', out);
            break;
        case DAQR_CBOR_ARRAY:
            fputc('[', out);
            for (size_t i = 0; i < v->v.arr.len; i++) {
                if (i) fputs(", ", out);
                daqr_edn_print_cbor(&v->v.arr.items[i], out);
            }
            fputc(']', out);
            break;
        case DAQR_CBOR_MAP:
            fputc('{', out);
            for (size_t i = 0; i < v->v.map.len; i++) {
                if (i) fputs(", ", out);
                daqr_edn_print_cbor(v->v.map.entries[i].key, out);
                fputs(": ", out);
                daqr_edn_print_cbor(v->v.map.entries[i].val, out);
            }
            fputc('}', out);
            break;
    }
}

static void daqr_edn_print_node(const daqr_node_t *n, FILE *out) {
    fputc('{', out);
    switch (n->kind) {
        case DAQR_NODE_DIR:
            fputs("\"children\": {", out);
            for (size_t i = 0; i < n->u.dir.count; i++) {
                if (i) fputs(", ", out);
                daqr_edn_print_text(&n->u.dir.children[i].name, out);
                fputs(": ", out);
                daqr_edn_print_node(n->u.dir.children[i].node, out);
            }
            fputc('}', out);
            break;
        case DAQR_NODE_FILE:
            fputs("\"content\": ", out);
            if (n->u.file.lost) fputs("null", out);
            else daqr_edn_print_bstr(n->u.file.content.data, n->u.file.content.len, out);
            if (n->u.file.has_link_group) {
                fputs(", \"link_group\": ", out);
                if (n->u.file.link_group_is_wide) {
                    fprintf(out, "\"w:%llu\"", (unsigned long long)n->u.file.link_group_val);
                } else {
                    fprintf(out, "\"s:%llu:%llu\"",
                        (unsigned long long)n->u.file.link_group_seg,
                        (unsigned long long)n->u.file.link_group_val);
                }
            }
            break;
        case DAQR_NODE_LINK:
            fputs("\"target\": ", out);
            daqr_edn_print_text(&n->u.link.target, out);
            break;
        case DAQR_NODE_FIFO:
            fputs("\"kind\": \"fifo\"", out);
            break;
        case DAQR_NODE_CHARDEV:
            fprintf(out, "\"kind\": \"char-device\", \"device\": [%llu, %llu]",
                (unsigned long long)n->u.dev.major, (unsigned long long)n->u.dev.minor);
            break;
        case DAQR_NODE_BLOCKDEV:
            fprintf(out, "\"kind\": \"block-device\", \"device\": [%llu, %llu]",
                (unsigned long long)n->u.dev.major, (unsigned long long)n->u.dev.minor);
            break;
        case DAQR_NODE_UNKNOWN:
            fprintf(out, "\"kind\": %llu, \"data\": ", (unsigned long long)n->u.unk.kind_id);
            daqr_edn_print_bstr(n->u.unk.data.data, n->u.unk.data.len, out);
            break;
        case DAQR_NODE_TOMBSTONE:
            break;
    }
    if (n->extra) {
        fputs(", \"extra\": ", out);
        daqr_edn_print_cbor(n->extra, out);
    }
    if (n->fork_count > 0) {
        fputs(", \"forks\": {", out);
        for (size_t i = 0; i < n->fork_count; i++) {
            if (i) fputs(", ", out);
            daqr_edn_print_cbor(&n->forks[i].name, out);
            fputs(": ", out);
            if (n->forks[i].lost) fputs("null", out);
            else daqr_edn_print_bstr(n->forks[i].content.data, n->forks[i].content.len, out);
        }
        fputc('}', out);
    }
    fputc('}', out);
}

void daqr_print_edn(const daqr_archive_t *arc, FILE *out) {
    fputs("{\"root\": ", out);
    daqr_edn_print_node(arc->root, out);
    if (arc->extra.kind == DAQR_CBOR_MAP && arc->extra.v.map.len > 0) {
        fputs(", \"extra\": ", out);
        daqr_edn_print_cbor(&arc->extra, out);
    }
    fputs("}\n", out);
}

////////////////////////////////////////////////////////////////////////////////
// 6. WebAssembly Modules: Split-Form Joiner & WAH JIT Executor (M2..M156) /////
////////////////////////////////////////////////////////////////////////////////

typedef struct {
    uint8_t *data;
    size_t len;
    size_t cap;
} daqr_buf_t;

static bool daqr_buf_reserve(daqr_buf_t *b, size_t add) {
    size_t need;
    if (!daqr_add_sz(b->len, add, &need)) return false;
    if (need <= b->cap) return true;
    size_t ncap = b->cap ? b->cap * 2 : 256;
    while (ncap < need) {
        if (ncap > SIZE_MAX / 2) { ncap = need; break; }
        ncap *= 2;
    }
    uint8_t *nd = (uint8_t *)realloc(b->data, ncap);
    if (!nd) return false;
    b->data = nd;
    b->cap = ncap;
    return true;
}

static bool daqr_buf_push(daqr_buf_t *b, const uint8_t *p, size_t n) {
    if (n == 0) return true;
    if (!daqr_buf_reserve(b, n)) return false;
    memcpy(b->data + b->len, p, n);
    b->len += n;
    return true;
}

static bool daqr_buf_push_u8(daqr_buf_t *b, uint8_t v) {
    return daqr_buf_push(b, &v, 1);
}

static bool daqr_buf_write_leb128(daqr_buf_t *b, uint64_t v) {
    uint8_t tmp[10];
    size_t n = 0;
    do {
        uint8_t byte = (uint8_t)(v & 0x7Fu);
        v >>= 7;
        if (v) byte |= 0x80u;
        tmp[n++] = byte;
    } while (v);
    return daqr_buf_push(b, tmp, n);
}

// M12, M13: LEB128 of at most m bytes (drops bits past 64, preserves raw bytes)
static bool daqr_split_read_leb(daqr_reader_t *s, unsigned max_bytes, uint64_t *out_val,
                                const uint8_t **out_raw, size_t *out_raw_len) {
    size_t start = s->pos;
    uint64_t val = 0;
    unsigned shift = 0;
    for (unsigned i = 0; i < max_bytes; i++) {
        if (s->pos >= s->len) return false;
        uint8_t b = s->p[s->pos++];
        if (shift < 64) val |= (uint64_t)(b & 0x7Fu) << shift;
        if ((b & 0x80u) == 0) {
            if (out_val) *out_val = val;
            if (out_raw) *out_raw = s->p + start;
            if (out_raw_len) *out_raw_len = s->pos - start;
            return true;
        }
        shift += 7;
    }
    return false;
}

static bool daqr_split_copy_leb(daqr_reader_t *s, unsigned max_bytes, daqr_buf_t *out, uint64_t *out_val) {
    const uint8_t *raw;
    size_t rlen;
    if (!daqr_split_read_leb(s, max_bytes, out_val, &raw, &rlen)) return false;
    return daqr_buf_push(out, raw, rlen);
}

static bool daqr_split_copy_bytes(daqr_reader_t *s, size_t n, daqr_buf_t *out) {
    const uint8_t *p;
    if (!daqr_read_bytes(s, &p, n)) return false;
    return daqr_buf_push(out, p, n);
}

// M45: memory argument in split form
static bool daqr_split_memarg(daqr_reader_t st[14], daqr_buf_t *out) {
    uint64_t a;
    if (!daqr_split_copy_leb(&st[4], 5, out, &a)) return false;
    if (a & 0x40u) {
        if (!daqr_split_copy_leb(&st[12], 5, out, NULL)) return false;
    }
    uint8_t first;
    if (!daqr_read_u8(&st[4], &first)) return false;
    if (!daqr_buf_push_u8(out, first)) return false;
    if (first & 0x80u) {
        if (!daqr_split_copy_leb(&st[9], 9, out, NULL)) return false;
    }
    return true;
}

// M26..M49: join split expression
static bool daqr_split_expr(daqr_reader_t st[14], daqr_buf_t *out) {
    uint64_t depth = 0;
    uint32_t recent[256];
    size_t recent_len = 0;
    uint64_t next_local = 0;

    for (;;) {
        uint8_t op;
        if (!daqr_read_u8(&st[4], &op)) return false;
        if (!daqr_buf_push_u8(out, op)) return false;

        if (op == 0x02 || op == 0x03 || op == 0x04) { // M28
            if (!daqr_split_copy_leb(&st[8], 5, out, NULL)) return false;
            depth++;
        } else if (op == 0x0B) { // M29
            if (depth == 0) return true;
            depth--;
        } else if (op == 0x0C || op == 0x0D) { // M30
            if (!daqr_split_copy_leb(&st[6], 5, out, NULL)) return false;
        } else if (op == 0x0E) { // M31
            uint64_t n;
            if (!daqr_split_copy_leb(&st[7], 5, out, &n)) return false;
            if (n > (uint64_t)st[7].len) return false;
            for (uint64_t i = 0; i <= n; i++) {
                if (!daqr_split_copy_leb(&st[7], 5, out, NULL)) return false;
            }
        } else if (op == 0x10 || op == 0x12) { // M32
            if (!daqr_split_copy_leb(&st[4], 5, out, NULL)) return false;
        } else if (op == 0x11 || op == 0x13) { // M33
            if (!daqr_split_copy_leb(&st[12], 5, out, NULL)) return false;
            if (!daqr_split_copy_leb(&st[12], 5, out, NULL)) return false;
        } else if (op == 0x1C) { // M34
            uint64_t n;
            if (!daqr_split_copy_leb(&st[12], 5, out, &n)) return false;
            if (n > (uint64_t)(st[12].len - st[12].pos)) return false;
            if (!daqr_split_copy_bytes(&st[12], (size_t)n, out)) return false;
        } else if (op == 0x20 || op == 0x21 || op == 0x22) { // M46..M49
            uint64_t c;
            if (!daqr_split_read_leb(&st[5], 10, &c, NULL, NULL)) return false;
            uint32_t loc;
            if (c < (uint64_t)recent_len) {
                loc = recent[(size_t)c];
            } else {
                uint64_t d = c - (uint64_t)recent_len;
                int64_t delta;
                if ((d & 1u) == 0) {
                    uint64_t half = d >> 1;
                    if (half > (uint64_t)INT64_MAX) return false;
                    delta = (int64_t)half;
                } else {
                    uint64_t half = (d >> 1) + 1;
                    if (half > (uint64_t)INT64_MAX) return false;
                    delta = -(int64_t)half;
                }
                int64_t res = (int64_t)next_local + delta;
                if (res < 0 || res >= (int64_t)(UINT64_C(1) << 32)) return false; // M48
                loc = (uint32_t)res;
            }
            if (!daqr_buf_write_leb128(out, loc)) return false;
            // M49: MTF-256
            size_t found = recent_len;
            for (size_t k = 0; k < recent_len; k++) {
                if (recent[k] == loc) { found = k; break; }
            }
            if (found < recent_len) {
                if (found > 0) memmove(&recent[1], &recent[0], found * sizeof(uint32_t));
                recent[0] = loc;
            } else {
                size_t move_n = recent_len < 256 ? recent_len : 255;
                if (move_n > 0) memmove(&recent[1], &recent[0], move_n * sizeof(uint32_t));
                recent[0] = loc;
                if (recent_len < 256) recent_len++;
            }
            if ((uint64_t)loc + 1 > next_local) next_local = (uint64_t)loc + 1;
        } else if ((op >= 0x23 && op <= 0x26) || op == 0x3F || op == 0x40 || op == 0xD0 || op == 0xD2) { // M35
            if (!daqr_split_copy_leb(&st[12], 5, out, NULL)) return false;
        } else if (op >= 0x28 && op <= 0x3E) { // M45
            if (!daqr_split_memarg(st, out)) return false;
        } else if (op == 0x41) { // M36
            if (!daqr_split_copy_leb(&st[4], 5, out, NULL)) return false;
        } else if (op == 0x42) { // M37
            if (!daqr_split_copy_leb(&st[10], 10, out, NULL)) return false;
        } else if (op == 0x43) { // M38
            if (!daqr_split_copy_bytes(&st[11], 4, out)) return false;
        } else if (op == 0x44) { // M39
            if (!daqr_split_copy_bytes(&st[11], 8, out)) return false;
        } else if (op == 0x00 || op == 0x01 || op == 0x05 || op == 0x0F || op == 0x1A || op == 0x1B ||
                   (op >= 0x45 && op <= 0xC4) || op == 0xD1) { // M40
            // no immediates
        } else if (op == 0xFC) { // M41, M42
            uint64_t x;
            if (!daqr_split_copy_leb(&st[4], 5, out, &x)) return false;
            if (x <= 7) {
                // none
            } else if (x == 8 || x == 10 || x == 12 || x == 14) {
                if (!daqr_split_copy_leb(&st[12], 5, out, NULL)) return false;
                if (!daqr_split_copy_leb(&st[12], 5, out, NULL)) return false;
            } else if (x == 9 || x == 11 || x == 13 || (x >= 15 && x <= 17)) {
                if (!daqr_split_copy_leb(&st[12], 5, out, NULL)) return false;
            } else {
                return false;
            }
        } else if (op == 0xFD) { // M43, M44
            uint64_t x;
            if (!daqr_split_copy_leb(&st[4], 5, out, &x)) return false;
            if (x <= 11 || x == 92 || x == 93) {
                if (!daqr_split_memarg(st, out)) return false;
            } else if (x == 12 || x == 13) {
                if (!daqr_split_copy_bytes(&st[11], 16, out)) return false;
            } else if (x >= 21 && x <= 34) {
                if (!daqr_split_copy_bytes(&st[11], 1, out)) return false;
            } else if (x >= 84 && x <= 91) {
                if (!daqr_split_memarg(st, out)) return false;
                if (!daqr_split_copy_bytes(&st[11], 1, out)) return false;
            } else if ((x >= 14 && x <= 20) || (x >= 35 && x <= 83) || (x >= 94 && x <= 255)) {
                // none
            } else {
                return false;
            }
        } else {
            return false; // M27
        }
    }
}

// Join split-form module (M3, M9..M49)
static daqr_error_t daqr_join_split_module(const uint8_t *decoded, size_t len,
                                           uint8_t **out_wasm, size_t *out_len) {
    daqr_reader_t r = { decoded, len, 0 };
    uint8_t cnt;
    DAQR_ENSURE(daqr_read_u8(&r, &cnt) && cnt == 13, DAQR_ERROR_INVALID); // M9
    uint64_t slens[13];
    uint64_t sum = 0;
    for (int i = 0; i < 13; i++) {
        DAQR_ENSURE(daqr_read_leb128(&r, &slens[i], false), DAQR_ERROR_INVALID);
        DAQR_ENSURE(daqr_add_u64(sum, slens[i], &sum), DAQR_ERROR_INVALID);
    }
    size_t pay_len = r.len - r.pos;
    DAQR_ENSURE(sum <= (uint64_t)pay_len, DAQR_ERROR_INVALID); // M11

    daqr_reader_t st[14];
    size_t off = r.pos;
    for (int i = 0; i < 13; i++) {
        st[i].p = decoded + off;
        st[i].len = (size_t)slens[i];
        st[i].pos = 0;
        off += (size_t)slens[i];
    }
    st[13].p = decoded + off;
    st[13].len = len - off;
    st[13].pos = 0;

    daqr_buf_t out = {0};
    const uint8_t *hdr;
    if (!daqr_read_bytes(&st[0], &hdr, 8) ||
        memcmp(hdr, "\x00\x61\x73\x6D\x01\x00\x00\x00", 8) != 0) {
        free(out.data); return DAQR_ERROR_INVALID; // M14
    }
    if (!daqr_buf_push(&out, hdr, 8)) { free(out.data); return DAQR_ERROR_OOM; }

    while (st[0].pos < st[0].len) {
        uint8_t id;
        daqr_read_u8(&st[0], &id);
        if (!daqr_buf_push_u8(&out, id)) { free(out.data); return DAQR_ERROR_OOM; }
        if (id == 10 || id == 11) {
            uint8_t k;
            if (!daqr_read_u8(&st[0], &k) || (k != 0 && k != 1)) {
                free(out.data); return DAQR_ERROR_INVALID; // M15
            }
            if (k == 0) { // M16: split code or data section
                daqr_buf_t sec = {0};
                uint64_t count;
                if (!daqr_split_copy_leb(&st[0], 5, &sec, &count)) {
                    free(sec.data); free(out.data); return DAQR_ERROR_INVALID;
                }
                for (uint64_t i = 0; i < count; i++) {
                    if (id == 10) {
                        uint8_t f;
                        if (!daqr_read_u8(&st[0], &f) || (f != 0 && f != 1)) {
                            free(sec.data); free(out.data); return DAQR_ERROR_INVALID; // M21
                        }
                        if (f == 0) { // M22, M23
                            daqr_buf_t body = {0};
                            uint64_t nloc;
                            if (!daqr_split_copy_leb(&st[3], 5, &body, &nloc)) {
                                free(body.data); free(sec.data); free(out.data); return DAQR_ERROR_INVALID;
                            }
                            if (nloc > (uint64_t)st[3].len) {
                                free(body.data); free(sec.data); free(out.data); return DAQR_ERROR_INVALID;
                            }
                            for (uint64_t j = 0; j < nloc; j++) {
                                if (!daqr_split_copy_leb(&st[3], 5, &body, NULL) ||
                                    !daqr_split_copy_bytes(&st[3], 1, &body)) {
                                    free(body.data); free(sec.data); free(out.data); return DAQR_ERROR_INVALID;
                                }
                            }
                            if (!daqr_split_expr(st, &body) || body.len >= (UINT64_C(1) << 32)) {
                                free(body.data); free(sec.data); free(out.data); return DAQR_ERROR_INVALID;
                            }
                            if (!daqr_buf_write_leb128(&sec, (uint64_t)body.len) ||
                                !daqr_buf_push(&sec, body.data, body.len)) {
                                free(body.data); free(sec.data); free(out.data); return DAQR_ERROR_OOM;
                            }
                            free(body.data);
                        } else { // M24
                            uint64_t flen;
                            if (!daqr_split_copy_leb(&st[1], 5, &sec, &flen) ||
                                flen > (uint64_t)(st[1].len - st[1].pos) ||
                                !daqr_split_copy_bytes(&st[1], (size_t)flen, &sec)) {
                                free(sec.data); free(out.data); return DAQR_ERROR_INVALID;
                            }
                        }
                    } else { // M25: data segment
                        uint64_t kind;
                        if (!daqr_split_copy_leb(&st[12], 5, &sec, &kind)) {
                            free(sec.data); free(out.data); return DAQR_ERROR_INVALID;
                        }
                        if (kind == 2) {
                            if (!daqr_split_copy_leb(&st[12], 5, &sec, NULL)) {
                                free(sec.data); free(out.data); return DAQR_ERROR_INVALID;
                            }
                        }
                        if (kind != 1) {
                            if (!daqr_split_expr(st, &sec)) {
                                free(sec.data); free(out.data); return DAQR_ERROR_INVALID;
                            }
                        }
                        uint64_t dlen;
                        if (!daqr_split_copy_leb(&st[12], 5, &sec, &dlen) ||
                            dlen > (uint64_t)(st[13].len - st[13].pos) ||
                            !daqr_split_copy_bytes(&st[13], (size_t)dlen, &sec)) {
                            free(sec.data); free(out.data); return DAQR_ERROR_INVALID;
                        }
                    }
                }
                if (sec.len >= (UINT64_C(1) << 32)) { // M20
                    free(sec.data); free(out.data); return DAQR_ERROR_INVALID;
                }
                if (!daqr_buf_write_leb128(&out, (uint64_t)sec.len) ||
                    !daqr_buf_push(&out, sec.data, sec.len)) {
                    free(sec.data); free(out.data); return DAQR_ERROR_OOM;
                }
                free(sec.data);
                continue;
            }
        }
        // M17: kept section
        uint64_t n;
        daqr_reader_t *src = (id == 0) ? &st[2] : &st[1];
        if (!daqr_split_copy_leb(&st[0], 5, &out, &n) ||
            n > (uint64_t)(src->len - src->pos) ||
            !daqr_split_copy_bytes(src, (size_t)n, &out)) {
            free(out.data); return DAQR_ERROR_INVALID;
        }
    }
    // M18: every stream must have no bytes left
    for (int i = 0; i < 14; i++) {
        if (st[i].pos != st[i].len) { free(out.data); return DAQR_ERROR_INVALID; }
    }
    *out_wasm = out.data;
    *out_len = out.len;
    return DAQR_OK;
}

// --- Wasm Binary Scanner (Start section, aqr_task_slots, memory.grow target) ---
static bool daqr_wasm_skip_leb32(daqr_reader_t *r, uint32_t *out) {
    uint64_t v = 0;
    unsigned shift = 0;
    for (unsigned i = 0; i < 5; i++) {
        if (r->pos >= r->len) return false;
        uint8_t b = r->p[r->pos++];
        v |= (uint64_t)(b & 0x7Fu) << shift;
        if ((b & 0x80u) == 0) { if (out) *out = (uint32_t)v; return true; }
        shift += 7;
    }
    return false;
}

static bool daqr_wasm_skip_leb64(daqr_reader_t *r) {
    for (unsigned i = 0; i < 10; i++) {
        if (r->pos >= r->len) return false;
        if ((r->p[r->pos++] & 0x80u) == 0) return true;
    }
    return false;
}

// Scan already-validated WASM 2.0 + multi-memory + memory64 function body for memory.grow (0x40)
static bool daqr_wasm_check_mem_grow(const uint8_t *code, size_t len, bool has_work_mem, uint32_t work_mem_idx) {
    daqr_reader_t r = { code, len, 0 };
    uint32_t nloc;
    if (!daqr_wasm_skip_leb32(&r, &nloc)) return false;
    for (uint32_t i = 0; i < nloc; i++) {
        if (!daqr_wasm_skip_leb32(&r, NULL)) return false;
        uint8_t vt;
        if (!daqr_read_u8(&r, &vt)) return false;
    }
    while (r.pos < r.len) {
        uint8_t op;
        if (!daqr_read_u8(&r, &op)) return false;
        if (op == 0x02 || op == 0x03 || op == 0x04) { // block/loop/if
            if (!daqr_wasm_skip_leb32(&r, NULL)) return false;
        } else if (op == 0x0C || op == 0x0D || op == 0x10 || (op >= 0x20 && op <= 0x26) ||
                   op == 0x3F || op == 0x41 || op == 0xD0 || op == 0xD2) {
            if (!daqr_wasm_skip_leb32(&r, NULL)) return false;
        } else if (op == 0x40) { // memory.grow (M64)
            uint32_t midx;
            if (!daqr_wasm_skip_leb32(&r, &midx)) return false;
            if (!has_work_mem || midx != work_mem_idx) return false;
        } else if (op == 0x0E) { // br_table
            uint32_t cnt;
            if (!daqr_wasm_skip_leb32(&r, &cnt)) return false;
            for (uint32_t i = 0; i <= cnt; i++) if (!daqr_wasm_skip_leb32(&r, NULL)) return false;
        } else if (op == 0x11) { // call_indirect
            if (!daqr_wasm_skip_leb32(&r, NULL) || !daqr_wasm_skip_leb32(&r, NULL)) return false;
        } else if (op == 0x1C) { // typed select
            uint32_t cnt;
            if (!daqr_wasm_skip_leb32(&r, &cnt)) return false;
            if (r.len - r.pos < cnt) return false;
            r.pos += cnt;
        } else if (op >= 0x28 && op <= 0x3E) { // memarg
            uint32_t align;
            if (!daqr_wasm_skip_leb32(&r, &align)) return false;
            if (align & 0x40u) if (!daqr_wasm_skip_leb32(&r, NULL)) return false;
            if (!daqr_wasm_skip_leb64(&r)) return false;
        } else if (op == 0x42) {
            if (!daqr_wasm_skip_leb64(&r)) return false;
        } else if (op == 0x43) {
            { if (r.len - r.pos < 4) return false; r.pos += 4; }
        } else if (op == 0x44) {
            { if (r.len - r.pos < 8) return false; r.pos += 8; }
        } else if (op == 0xFC) {
            uint32_t sub;
            if (!daqr_wasm_skip_leb32(&r, &sub)) return false;
            if (sub == 8 || sub == 10 || sub == 12 || sub == 14) {
                if (!daqr_wasm_skip_leb32(&r, NULL) || !daqr_wasm_skip_leb32(&r, NULL)) return false;
            } else if (sub == 9 || sub == 11 || sub == 13 || (sub >= 15 && sub <= 17)) {
                if (!daqr_wasm_skip_leb32(&r, NULL)) return false;
            }
        } else if (op == 0xFD) {
            uint32_t sub;
            if (!daqr_wasm_skip_leb32(&r, &sub)) return false;
            if (sub <= 11 || sub == 92 || sub == 93) {
                uint32_t align;
                if (!daqr_wasm_skip_leb32(&r, &align)) return false;
                if (align & 0x40u) if (!daqr_wasm_skip_leb32(&r, NULL)) return false;
                if (!daqr_wasm_skip_leb64(&r)) return false;
            } else if (sub == 12 || sub == 13) {
                { if (r.len - r.pos < 16) return false; r.pos += 16; }
            } else if (sub >= 21 && sub <= 34) {
                { if (r.len - r.pos < 1) return false; r.pos += 1; }
            } else if (sub >= 84 && sub <= 91) {
                uint32_t align;
                if (!daqr_wasm_skip_leb32(&r, &align)) return false;
                if (align & 0x40u) if (!daqr_wasm_skip_leb32(&r, NULL)) return false;
                if (!daqr_wasm_skip_leb64(&r)) return false;
                { if (r.len - r.pos < 1) return false; r.pos += 1; }
            }
        }
    }
    return true;
}

typedef struct {
    wah_module_t wmod;
    bool parsed;
    bool is_part;              // true = aqr_apply_part, false = aqr_apply_whole
    uint32_t entry_func_idx;
    bool has_spawn;
    uint32_t task_func_idx;
    uint8_t *task_slots;       // raw aqr_task_slots bytes (low 7 bits = slots, bit 7 = gang)
    size_t num_classes;

    bool has_work_mem;
    uint32_t work_mem_idx;
    uint64_t work_min_pages, work_max_pages;

    bool has_params_mem;
    uint32_t params_mem_idx;

    // Imported resource/input/output memory descriptors
    struct { uint32_t id; uint32_t mem_idx; } *res_mems;
    size_t res_mem_count;
    struct { uint32_t id; uint32_t mem_idx; uint64_t window_pages; } *in_mems;
    size_t in_mem_count;
    struct { uint32_t id; uint32_t mem_idx; uint64_t window_pages; } *out_mems;
    size_t out_mem_count;
} daqr_wasm_mod_t;

static void daqr_free_wasm_mod(daqr_wasm_mod_t *m) {
    if (m->parsed) wah_free_module(&m->wmod);
    free(m->task_slots);
    free(m->res_mems);
    free(m->in_mems);
    free(m->out_mems);
    *m = (daqr_wasm_mod_t){0};
}

static bool daqr_parse_dec_u32_strict(const char *s, size_t len, uint32_t *out) {
    if (len == 0) return false;
    if (len > 1 && s[0] == '0') return false; // M73: no leading zeros
    uint64_t v = 0;
    for (size_t i = 0; i < len; i++) {
        if (s[i] < '0' || s[i] > '9') return false;
        v = v * 10 + (uint64_t)(s[i] - '0');
        if (v > UINT32_MAX) return false;
    }
    *out = (uint32_t)v;
    return true;
}

static bool daqr_check_func_sig(const wah_func_desc_t *fd, uint32_t np, const wah_type_t *pt,
                                uint32_t nr, const wah_type_t *rt) {
    if (fd->param_count != np || fd->result_count != nr) return false;
    for (uint32_t i = 0; i < np; i++) if (fd->param_types[i] != pt[i]) return false;
    for (uint32_t i = 0; i < nr; i++) if (fd->result_types[i] != rt[i]) return false;
    return true;
}

static daqr_error_t daqr_load_wasm_mod(const uint8_t *wasm, size_t wasm_len,
                                       uint64_t max_module_bytes, daqr_wasm_mod_t *out) {
    *out = (daqr_wasm_mod_t){0};
    DAQR_ENSURE(wasm_len <= max_module_bytes, DAQR_ERROR_RESOURCE); // G9

    wah_parse_options_t popts = {0};
    popts.features = WAH_FEATURE_WASM_V2 | WAH_FEATURE_MULTI_MEMORY | WAH_FEATURE_MEMORY64;
    popts.enable_fuel_metering = false; // Required for WAH JIT
    popts.disable_jit = false;

    wah_error_t werr = wah_parse_module(&out->wmod, wasm, wasm_len, &popts);
    if (werr == WAH_ERROR_OUT_OF_MEMORY || werr == WAH_ERROR_TOO_LARGE) return DAQR_ERROR_RESOURCE;
    if (werr != WAH_OK) return DAQR_ERROR_INVALID;
    out->parsed = true;

    daqr_error_t err = DAQR_OK;

    // M58, M60: check tables (no 64-bit tables)
    uint32_t tcnt = wah_module_table_count(&out->wmod);
    for (uint32_t i = 0; i < tcnt; i++) {
        wah_table_desc_t td;
        DAQR_ENSURE_GOTO(wah_module_table(&out->wmod, i, &td) == WAH_OK, DAQR_ERROR_INVALID, fail);
        DAQR_ENSURE_GOTO(td.addr_type == WAH_TYPE_I32, DAQR_ERROR_INVALID, fail); // M58
    }

    // M67: exports (exactly one of aqr_apply_whole or aqr_apply_part)
    wah_export_desc_t ex_whole = {0}, ex_part = {0};
    bool has_whole = (wah_export_by_name(&out->wmod, "aqr_apply_whole", &ex_whole) == WAH_OK &&
                      ex_whole.kind == WAH_KIND_FUNCTION);
    bool has_part  = (wah_export_by_name(&out->wmod, "aqr_apply_part", &ex_part) == WAH_OK &&
                      ex_part.kind == WAH_KIND_FUNCTION);
    DAQR_ENSURE_GOTO(has_whole != has_part, DAQR_ERROR_INVALID, fail); // M67
    out->is_part = has_part;
    out->entry_func_idx = has_part ? ex_part.index : ex_whole.index;

    // Inspect all imports (M59, M60, M62, M63, M65, M66, M72..M74)
    uint32_t icnt = wah_module_import_count(&out->wmod);
    uint32_t imported_mem_cnt = 0;
    for (uint32_t i = 0; i < icnt; i++) {
        wah_import_desc_t imp;
        DAQR_ENSURE_GOTO(wah_module_import(&out->wmod, i, &imp) == WAH_OK, DAQR_ERROR_INVALID, fail);
        DAQR_ENSURE_GOTO(imp.module_len == 3 && memcmp(imp.module, "aqr", 3) == 0, DAQR_ERROR_INVALID, fail); // M72
        if (imp.kind == WAH_KIND_MEMORY) {
            imported_mem_cnt++;
            const wah_memory_desc_t *md = &imp.u.memory;
            if (imp.name_len == 10 && memcmp(imp.name, "aqr_memory", 10) == 0) {
                DAQR_ENSURE_GOTO(!out->has_work_mem, DAQR_ERROR_INVALID, fail); // M63
                DAQR_ENSURE_GOTO(md->addr_type == WAH_TYPE_I32, DAQR_ERROR_INVALID, fail); // M59
                out->has_work_mem = true;
                out->work_mem_idx = imp.index;
                out->work_min_pages = md->min_pages;
                out->work_max_pages = md->max_pages;
            } else if (imp.name_len == 10 && memcmp(imp.name, "aqr_params", 10) == 0) {
                DAQR_ENSURE_GOTO(!out->has_params_mem, DAQR_ERROR_INVALID, fail);
                DAQR_ENSURE_GOTO(md->addr_type == WAH_TYPE_I64 && md->min_pages == 0 && md->max_pages == UINT64_MAX,
                                 DAQR_ERROR_INVALID, fail); // M65
                out->has_params_mem = true;
                out->params_mem_idx = imp.index;
            } else if (imp.name_len > 12 && memcmp(imp.name, "aqr_resource", 12) == 0) {
                uint32_t rid;
                DAQR_ENSURE_GOTO(daqr_parse_dec_u32_strict(imp.name + 12, imp.name_len - 12, &rid),
                                 DAQR_ERROR_INVALID, fail); // M73
                DAQR_ENSURE_GOTO(md->addr_type == WAH_TYPE_I64 && md->min_pages == 0 && md->max_pages == UINT64_MAX,
                                 DAQR_ERROR_INVALID, fail);
                for (size_t j = 0; j < out->res_mem_count; j++)
                    DAQR_ENSURE_GOTO(out->res_mems[j].id != rid, DAQR_ERROR_INVALID, fail); // M63
                void *np = daqr_realloc_array(out->res_mems, out->res_mem_count + 1, sizeof(*out->res_mems));
                DAQR_ENSURE_GOTO(np != NULL, DAQR_ERROR_OOM, fail);
                out->res_mems = np;
                out->res_mems[out->res_mem_count].id = rid;
                out->res_mems[out->res_mem_count].mem_idx = imp.index;
                out->res_mem_count++;
            } else if (imp.name_len > 9 && memcmp(imp.name, "aqr_input", 9) == 0) {
                uint32_t kid;
                DAQR_ENSURE_GOTO(daqr_parse_dec_u32_strict(imp.name + 9, imp.name_len - 9, &kid),
                                 DAQR_ERROR_INVALID, fail);
                DAQR_ENSURE_GOTO(md->addr_type == WAH_TYPE_I64 && md->min_pages == 0, DAQR_ERROR_INVALID, fail);
                if (!out->is_part) {
                    DAQR_ENSURE_GOTO(md->max_pages == UINT64_MAX, DAQR_ERROR_INVALID, fail); // M65
                } else {
                    DAQR_ENSURE_GOTO(md->max_pages == UINT64_MAX || md->max_pages >= 1, DAQR_ERROR_INVALID, fail); // M66
                }
                for (size_t j = 0; j < out->in_mem_count; j++)
                    DAQR_ENSURE_GOTO(out->in_mems[j].id != kid, DAQR_ERROR_INVALID, fail);
                void *np = daqr_realloc_array(out->in_mems, out->in_mem_count + 1, sizeof(*out->in_mems));
                DAQR_ENSURE_GOTO(np != NULL, DAQR_ERROR_OOM, fail);
                out->in_mems = np;
                out->in_mems[out->in_mem_count].id = kid;
                out->in_mems[out->in_mem_count].mem_idx = imp.index;
                out->in_mems[out->in_mem_count].window_pages = md->max_pages;
                out->in_mem_count++;
            } else if (imp.name_len > 10 && memcmp(imp.name, "aqr_output", 10) == 0) {
                uint32_t jid;
                DAQR_ENSURE_GOTO(daqr_parse_dec_u32_strict(imp.name + 10, imp.name_len - 10, &jid),
                                 DAQR_ERROR_INVALID, fail);
                DAQR_ENSURE_GOTO(md->addr_type == WAH_TYPE_I64 && md->min_pages == 0, DAQR_ERROR_INVALID, fail);
                if (!out->is_part) {
                    DAQR_ENSURE_GOTO(md->max_pages == UINT64_MAX, DAQR_ERROR_INVALID, fail);
                } else {
                    DAQR_ENSURE_GOTO(md->max_pages == UINT64_MAX || md->max_pages >= 1, DAQR_ERROR_INVALID, fail);
                }
                for (size_t j = 0; j < out->out_mem_count; j++)
                    DAQR_ENSURE_GOTO(out->out_mems[j].id != jid, DAQR_ERROR_INVALID, fail);
                void *np = daqr_realloc_array(out->out_mems, out->out_mem_count + 1, sizeof(*out->out_mems));
                DAQR_ENSURE_GOTO(np != NULL, DAQR_ERROR_OOM, fail);
                out->out_mems = np;
                out->out_mems[out->out_mem_count].id = jid;
                out->out_mems[out->out_mem_count].mem_idx = imp.index;
                out->out_mems[out->out_mem_count].window_pages = md->max_pages;
                out->out_mem_count++;
            } else {
                err = DAQR_ERROR_INVALID; goto fail;
            }
        } else if (imp.kind == WAH_KIND_FUNCTION) {
            const wah_func_desc_t *fd = &imp.u.func;
            static const wah_type_t t_i32_i64[2] = { WAH_TYPE_I32, WAH_TYPE_I64 };
            static const wah_type_t t_i32x5[5]   = { WAH_TYPE_I32, WAH_TYPE_I32, WAH_TYPE_I32, WAH_TYPE_I32, WAH_TYPE_I32 };
            static const wah_type_t t_i32x4[4]   = { WAH_TYPE_I32, WAH_TYPE_I32, WAH_TYPE_I32, WAH_TYPE_I32 };
            static const wah_type_t t_i32x3[3]   = { WAH_TYPE_I32, WAH_TYPE_I32, WAH_TYPE_I32 };
            static const wah_type_t t_i32x2[2]   = { WAH_TYPE_I32, WAH_TYPE_I32 };
            static const wah_type_t t_i32[1]     = { WAH_TYPE_I32 };
            if ((imp.name_len == 11 && memcmp(imp.name, "aqr_request", 11) == 0) ||
                (imp.name_len == 11 && memcmp(imp.name, "aqr_release", 11) == 0) ||
                (imp.name_len == 10 && memcmp(imp.name, "aqr_commit", 10) == 0)) {
                DAQR_ENSURE_GOTO(out->is_part, DAQR_ERROR_INVALID, fail); // M74
                DAQR_ENSURE_GOTO(daqr_check_func_sig(fd, 2, t_i32_i64, 0, NULL), DAQR_ERROR_INVALID, fail);
            } else if (imp.name_len == 13 && memcmp(imp.name, "aqr_heartbeat", 13) == 0) {
                DAQR_ENSURE_GOTO(daqr_check_func_sig(fd, 0, NULL, 0, NULL), DAQR_ERROR_INVALID, fail);
            } else if (imp.name_len == 7 && memcmp(imp.name, "aqr_log", 7) == 0) {
                DAQR_ENSURE_GOTO(daqr_check_func_sig(fd, 2, t_i32x2, 0, NULL), DAQR_ERROR_INVALID, fail);
            } else if (imp.name_len == 9 && memcmp(imp.name, "aqr_spawn", 9) == 0) {
                DAQR_ENSURE_GOTO(daqr_check_func_sig(fd, 5, t_i32x5, 1, t_i32), DAQR_ERROR_INVALID, fail);
                out->has_spawn = true;
            } else if (imp.name_len == 10 && memcmp(imp.name, "aqr_result", 10) == 0) {
                DAQR_ENSURE_GOTO(daqr_check_func_sig(fd, 2, t_i32x2, 0, NULL), DAQR_ERROR_INVALID, fail);
            } else if (imp.name_len == 8 && memcmp(imp.name, "aqr_join", 8) == 0) {
                DAQR_ENSURE_GOTO(daqr_check_func_sig(fd, 2, t_i32x2, 1, t_i32), DAQR_ERROR_INVALID, fail);
            } else if (imp.name_len == 8 && memcmp(imp.name, "aqr_take", 8) == 0) {
                DAQR_ENSURE_GOTO(daqr_check_func_sig(fd, 4, t_i32x4, 0, NULL), DAQR_ERROR_INVALID, fail);
            } else if (imp.name_len == 8 && memcmp(imp.name, "aqr_chan", 8) == 0) {
                DAQR_ENSURE_GOTO(daqr_check_func_sig(fd, 1, t_i32, 1, t_i32), DAQR_ERROR_INVALID, fail);
            } else if (imp.name_len == 8 && memcmp(imp.name, "aqr_send", 8) == 0) {
                DAQR_ENSURE_GOTO(daqr_check_func_sig(fd, 3, t_i32x3, 0, NULL), DAQR_ERROR_INVALID, fail);
            } else if (imp.name_len == 8 && memcmp(imp.name, "aqr_recv", 8) == 0) {
                DAQR_ENSURE_GOTO(daqr_check_func_sig(fd, 3, t_i32x3, 1, t_i32), DAQR_ERROR_INVALID, fail);
            } else if (imp.name_len == 9 && memcmp(imp.name, "aqr_close", 9) == 0) {
                DAQR_ENSURE_GOTO(daqr_check_func_sig(fd, 1, t_i32, 0, NULL), DAQR_ERROR_INVALID, fail);
            } else {
                err = DAQR_ERROR_INVALID; goto fail;
            }
        } else {
            // M60, M72: no imported tables, globals, or tags
            err = DAQR_ERROR_INVALID; goto fail;
        }
    }
    // M62: defines no memory of its own
    DAQR_ENSURE_GOTO(wah_module_memory_count(&out->wmod) == imported_mem_cnt, DAQR_ERROR_INVALID, fail);

    // Walk raw Wasm sections for start section (M61), aqr_task_slots (M69..M71), and memory.grow (M64)
    {
        daqr_reader_t r = { wasm, wasm_len, 8 };
        int task_slots_sections = 0;
        while (r.pos < r.len) {
            uint8_t sid;
            uint32_t slen;
            DAQR_ENSURE_GOTO(daqr_read_u8(&r, &sid) && daqr_wasm_skip_leb32(&r, &slen), DAQR_ERROR_INVALID, fail);
            DAQR_ENSURE_GOTO((size_t)slen <= r.len - r.pos, DAQR_ERROR_INVALID, fail);
            const uint8_t *sp = r.p + r.pos;
            r.pos += slen;

            if (sid == 8) { // M61: no start function
                err = DAQR_ERROR_INVALID; goto fail;
            } else if (sid == 0) { // Custom section
                daqr_reader_t cr = { sp, slen, 0 };
                uint32_t nlen;
                if (daqr_wasm_skip_leb32(&cr, &nlen) && (size_t)nlen <= cr.len - cr.pos) {
                    if (nlen == 14 && memcmp(cr.p + cr.pos, "aqr_task_slots", 14) == 0) {
                        task_slots_sections++;
                        cr.pos += nlen;
                        size_t dlen = cr.len - cr.pos;
                        DAQR_ENSURE_GOTO(task_slots_sections == 1 && dlen >= 1, DAQR_ERROR_INVALID, fail); // M69
                        out->task_slots = (uint8_t *)daqr_malloc(dlen);
                        DAQR_ENSURE_GOTO(out->task_slots != NULL, DAQR_ERROR_OOM, fail);
                        memcpy(out->task_slots, cr.p + cr.pos, dlen);
                        out->num_classes = dlen;
                        for (size_t j = 0; j < dlen; j++) {
                            uint8_t sl = out->task_slots[j] & 0x7Fu;
                            DAQR_ENSURE_GOTO(sl >= 1 && sl <= 64, DAQR_ERROR_INVALID, fail); // M70
                        }
                    }
                }
            } else if (sid == 10) { // Code section: check memory.grow (M64)
                daqr_reader_t cr = { sp, slen, 0 };
                uint32_t fcnt;
                DAQR_ENSURE_GOTO(daqr_wasm_skip_leb32(&cr, &fcnt), DAQR_ERROR_INVALID, fail);
                for (uint32_t fi = 0; fi < fcnt; fi++) {
                    uint32_t blen;
                    DAQR_ENSURE_GOTO(daqr_wasm_skip_leb32(&cr, &blen) && (size_t)blen <= cr.len - cr.pos,
                                     DAQR_ERROR_INVALID, fail);
                    DAQR_ENSURE_GOTO(daqr_wasm_check_mem_grow(cr.p + cr.pos, blen, out->has_work_mem, out->work_mem_idx),
                                     DAQR_ERROR_INVALID, fail);
                    cr.pos += blen;
                }
            }
        }
        if (out->has_spawn) {
            DAQR_ENSURE_GOTO(task_slots_sections == 1, DAQR_ERROR_INVALID, fail); // M69
            wah_export_desc_t ex_task = {0};
            static const wah_type_t t_i32x2[2] = { WAH_TYPE_I32, WAH_TYPE_I32 };
            DAQR_ENSURE_GOTO(wah_export_by_name(&out->wmod, "aqr_task", &ex_task) == WAH_OK &&
                             ex_task.kind == WAH_KIND_FUNCTION &&
                             daqr_check_func_sig(&ex_task.u.func, 2, t_i32x2, 0, NULL),
                             DAQR_ERROR_INVALID, fail); // M68
            out->task_func_idx = ex_task.index;
        } else {
            DAQR_ENSURE_GOTO(task_slots_sections == 0, DAQR_ERROR_INVALID, fail); // M71
        }
    }
    return DAQR_OK;

fail:
    daqr_free_wasm_mod(out);
    return err;
}

// --- Cooperative Task / Gang / Channel Runtime (M75..M156) ---

typedef struct daqr_app_s daqr_app_t;
typedef struct daqr_inst_s daqr_inst_t;
typedef struct daqr_unit_s daqr_unit_t;

typedef struct {
    uint64_t limit;
    uint64_t mem_bytes;
    uint64_t chan_bytes;
    // Sum of per-instance table charges: max(0, elems*16 - 65536)
    uint64_t table_bytes;
    bool exceeded;
} daqr_budget_t;

typedef struct {
    uint32_t dst;
    uint8_t *data;
    uint32_t len;
} daqr_region_t;

typedef struct {
    uint8_t *data;
    size_t len;
} daqr_chan_msg_t;

typedef struct {
    uint32_t cap;
    bool closed;
    daqr_inst_t *sender;
    daqr_inst_t *receiver;
    daqr_unit_t *owner; // Gang unit that owns this channel, or NULL if ungiven
    daqr_chan_msg_t *q;
    size_t q_head, q_len, q_cap;
} daqr_channel_t;

typedef struct {
    daqr_inst_t **tasks;
    size_t count;
    uint32_t cls;
    daqr_unit_t *gang_unit; // non-NULL if gang class
} daqr_handle_t;

typedef enum {
    DAQR_TASK_PENDING = 0,
    DAQR_TASK_RUNNING,
    DAQR_TASK_DONE,
    DAQR_TASK_FAILED,
    DAQR_TASK_TAKEN,
} daqr_task_state_t;

struct daqr_unit_s {
    uint32_t cls;
    bool is_gang;
    bool started;
    bool finished; // all tasks done or failed
    bool held;     // started && not all tasks taken
    daqr_inst_t *spawner;
    daqr_inst_t **tasks;
    size_t task_count;
    daqr_budget_t budget;
};

struct daqr_inst_s {
    daqr_app_t *app;
    bool is_task;
    uint32_t cls;          // Valid if is_task
    daqr_unit_t *unit;     // Owning unit (for tasks)
    daqr_budget_t *budget; // Points to app->app_budget or unit->budget
    daqr_task_state_t state;
    daqr_error_t fail_err;
    bool waiting;

    // Task spawn parameters
    daqr_region_t *regions; // Shared with sibling tasks of the same spawn (owned by spawn)
    size_t region_count;
    uint32_t arg;
    uint32_t idx;

    // Task result set by aqr_result
    uint8_t *result;
    size_t result_len;

    // Spawned handles and ungiven channels
    daqr_handle_t *handles;
    size_t handle_count, handle_cap;
    uint32_t *ungiven_chans;
    size_t ungiven_count, ungiven_cap;

    // Per-instance table element accounting (M94)
    uint64_t total_table_elems;
    uint64_t table_charged;

    // WAH execution state
    wah_module_t host_mod;
    bool host_mod_init;
    wah_exec_context_t ctx;
    bool ctx_init;
};

struct daqr_app_s {
    const daqr_wasm_mod_t *mod;
    const daqr_bytes_t *inputs;
    size_t num_inputs;
    const daqr_bytes_t *resources;
    size_t num_resources;
    daqr_bytes_t params;
    const uint64_t *out_sizes;
    size_t num_outputs;
    const uint64_t *task_limits;
    uint64_t deadline_us;

    // Part module input visible ranges and output buffers
    uint64_t *in_lo, *in_hi, *in_win_bytes;
    daqr_buf_t *outputs;
    uint64_t *out_win_bytes;

    daqr_budget_t app_budget;
    daqr_inst_t *root;

    // All spawned units in spawn order
    daqr_unit_t **units;
    size_t unit_count, unit_cap;

    // All task instances (for cleanup)
    daqr_inst_t **all_tasks;
    size_t all_task_count, all_task_cap;

    // Shared region allocations to free at end
    struct { daqr_region_t *regs; size_t cnt; } *reg_batches;
    size_t reg_batch_count, reg_batch_cap;

    // Channels
    daqr_channel_t *chans;
    size_t chan_count, chan_cap;

    // Per-class running & held counts
    size_t *class_running;
    size_t *class_held;
    bool made_progress;
};

static uint64_t daqr_budget_used(const daqr_budget_t *b) {
    uint64_t s = b->mem_bytes + b->table_bytes;
    if (s < b->mem_bytes) return UINT64_MAX;
    uint64_t s2 = s + b->chan_bytes;
    if (s2 < s) return UINT64_MAX;
    return s2;
}

static wah_error_t daqr_mem_limiter_grow(void *ud, const wah_module_t *m, uint32_t idx,
                                         uint64_t old_sz, uint64_t new_sz) {
    (void)m; (void)idx;
    daqr_inst_t *inst = (daqr_inst_t *)ud;
    daqr_budget_t *b = inst->budget;
    uint64_t delta = new_sz - old_sz;
    uint64_t used = daqr_budget_used(b);
    if (used > b->limit || delta > b->limit - used) {
        b->exceeded = true;
        return WAH_ERROR_TOO_LARGE; // Traps immediately -> DAQR_ERROR_RESOURCE (M87, M95)
    }
    b->mem_bytes += delta;
    return WAH_OK;
}

static void daqr_mem_limiter_fail(void *ud, const wah_module_t *m, uint32_t idx,
                                  uint64_t old_sz, uint64_t new_sz) {
    (void)m; (void)idx;
    daqr_inst_t *inst = (daqr_inst_t *)ud;
    inst->budget->mem_bytes -= (new_sz - old_sz);
}

static void daqr_mem_limiter_release(void *ud, const wah_module_t *m, uint32_t idx, uint64_t sz) {
    (void)m; (void)idx;
    daqr_inst_t *inst = (daqr_inst_t *)ud;
    if (inst->budget->mem_bytes >= sz) inst->budget->mem_bytes -= sz;
    else inst->budget->mem_bytes = 0;
}

// M94: 16 bytes per element, less 65536 bytes for all tables of the instance together
static uint64_t daqr_table_charge_for_elems(uint64_t elems) {
    if (elems <= 4096) return 0;
    uint64_t bytes;
    if (!daqr_mul_u64(elems - 4096, 16, &bytes)) return UINT64_MAX;
    return bytes;
}

static wah_error_t daqr_tbl_limiter_grow(void *ud, const wah_module_t *m, uint32_t idx,
                                         uint64_t old_el, uint64_t new_el) {
    (void)m; (void)idx;
    daqr_inst_t *inst = (daqr_inst_t *)ud;
    daqr_budget_t *b = inst->budget;
    uint64_t new_tot;
    if (!daqr_add_u64(inst->total_table_elems, new_el - old_el, &new_tot)) {
        b->exceeded = true; return WAH_ERROR_TOO_LARGE;
    }
    uint64_t new_chg = daqr_table_charge_for_elems(new_tot);
    uint64_t delta = new_chg - inst->table_charged;
    uint64_t used = daqr_budget_used(b);
    if (used > b->limit || delta > b->limit - used) {
        b->exceeded = true;
        return WAH_ERROR_TOO_LARGE; // M83, M95
    }
    inst->total_table_elems = new_tot;
    inst->table_charged = new_chg;
    b->table_bytes += delta;
    return WAH_OK;
}

static void daqr_tbl_limiter_fail(void *ud, const wah_module_t *m, uint32_t idx,
                                  uint64_t old_el, uint64_t new_el) {
    (void)m; (void)idx;
    daqr_inst_t *inst = (daqr_inst_t *)ud;
    uint64_t prev_tot = inst->total_table_elems - (new_el - old_el);
    uint64_t prev_chg = daqr_table_charge_for_elems(prev_tot);
    inst->budget->table_bytes -= (inst->table_charged - prev_chg);
    inst->total_table_elems = prev_tot;
    inst->table_charged = prev_chg;
}

static void daqr_tbl_limiter_release(void *ud, const wah_module_t *m, uint32_t idx, uint64_t el) {
    (void)m; (void)idx; (void)el;
    daqr_inst_t *inst = (daqr_inst_t *)ud;
    if (inst->budget->table_bytes >= inst->table_charged) inst->budget->table_bytes -= inst->table_charged;
    else inst->budget->table_bytes = 0;
    inst->total_table_elems = 0;
    inst->table_charged = 0;
}

static uint64_t daqr_pages_for_len(uint64_t len) {
    if (len == 0) return 0;
    return (len - 1) / 65536 + 1;
}

static bool daqr_get_work_mem(daqr_inst_t *inst, uint8_t **data, uint64_t *size) {
    if (!inst->app->mod->has_work_mem) { *data = NULL; *size = 0; return true; }
    return wah_memory_data(&inst->ctx, inst->app->mod->work_mem_idx, data, size) == WAH_OK;
}

// --- Host functions ---
static void daqr_hf_heartbeat(wah_call_context_t *ctx, void *ud) { (void)ctx; (void)ud; }
static void daqr_hf_log(wah_call_context_t *ctx, void *ud) { (void)ctx; (void)ud; } // M109: does nothing

static void daqr_hf_request(wah_call_context_t *ctx, void *ud) {
    (void)ud;
    daqr_inst_t *inst = (daqr_inst_t *)wah_exec_userdata(ctx);
    if (inst->is_task) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M97
    daqr_app_t *app = inst->app;
    uint32_t k = (uint32_t)wah_param_i32(ctx, 0);
    uint64_t hi = (uint64_t)wah_param_i64(ctx, 1);
    // Find imported input k
    uint32_t mem_idx = UINT32_MAX;
    for (size_t i = 0; i < app->mod->in_mem_count; i++) {
        if (app->mod->in_mems[i].id == k) { mem_idx = app->mod->in_mems[i].mem_idx; break; }
    }
    if (mem_idx == UINT32_MAX || k >= app->num_inputs) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M98
    uint64_t in_len = app->inputs[k].len;
    if (hi < app->in_hi[k] || hi > in_len) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M99
    if (hi - app->in_lo[k] > app->in_win_bytes[k]) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M100
    if (hi > app->in_hi[k]) {
        uint8_t *mdata = NULL; uint64_t msize = 0;
        if (wah_memory_data(&inst->ctx, mem_idx, &mdata, &msize) != WAH_OK || msize == 0) {
            wah_trap(ctx, WAH_ERROR_TRAP); return;
        }
        uint64_t w = app->in_win_bytes[k];
        uint64_t cur = app->in_hi[k];
        while (cur < hi) {
            uint64_t off = cur % w;
            uint64_t chunk = w - off;
            if (chunk > hi - cur) chunk = hi - cur;
            memcpy(mdata + off, app->inputs[k].data + cur, (size_t)chunk);
            cur += chunk;
        }
        app->in_hi[k] = hi;
    }
}

static void daqr_hf_release(wah_call_context_t *ctx, void *ud) {
    (void)ud;
    daqr_inst_t *inst = (daqr_inst_t *)wah_exec_userdata(ctx);
    if (inst->is_task) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M97
    daqr_app_t *app = inst->app;
    uint32_t k = (uint32_t)wah_param_i32(ctx, 0);
    uint64_t lo = (uint64_t)wah_param_i64(ctx, 1);
    bool found = false;
    for (size_t i = 0; i < app->mod->in_mem_count; i++) {
        if (app->mod->in_mems[i].id == k) { found = true; break; }
    }
    if (!found || k >= app->num_inputs) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M102
    if (lo < app->in_lo[k] || lo > app->in_hi[k]) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M103
    app->in_lo[k] = lo;
}

static void daqr_hf_commit(wah_call_context_t *ctx, void *ud) {
    (void)ud;
    daqr_inst_t *inst = (daqr_inst_t *)wah_exec_userdata(ctx);
    if (inst->is_task) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M97
    daqr_app_t *app = inst->app;
    uint32_t j = (uint32_t)wah_param_i32(ctx, 0);
    uint64_t hi = (uint64_t)wah_param_i64(ctx, 1);
    uint32_t mem_idx = UINT32_MAX;
    for (size_t i = 0; i < app->mod->out_mem_count; i++) {
        if (app->mod->out_mems[i].id == j) { mem_idx = app->mod->out_mems[i].mem_idx; break; }
    }
    if (mem_idx == UINT32_MAX || j >= app->num_outputs) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M104
    uint64_t cur_len = app->outputs[j].len;
    if (hi < cur_len || hi > app->out_sizes[j]) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M105
    if (hi - cur_len > app->out_win_bytes[j]) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M106
    if (hi > cur_len) {
        uint8_t *mdata = NULL; uint64_t msize = 0;
        if (wah_memory_data(&inst->ctx, mem_idx, &mdata, &msize) != WAH_OK || msize == 0) {
            wah_trap(ctx, WAH_ERROR_TRAP); return;
        }
        uint64_t w = app->out_win_bytes[j];
        uint64_t cur = cur_len;
        while (cur < hi) {
            uint64_t off = cur % w;
            uint64_t chunk = w - off;
            if (chunk > hi - cur) chunk = hi - cur;
            if (!daqr_buf_push(&app->outputs[j], mdata + off, (size_t)chunk)) {
                wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return;
            }
            cur += chunk;
        }
    }
}

static void daqr_hf_spawn(wah_call_context_t *ctx, void *ud) {
    (void)ud;
    daqr_inst_t *inst = (daqr_inst_t *)wah_exec_userdata(ctx);
    daqr_app_t *app = inst->app;
    uint32_t cls = (uint32_t)wah_param_i32(ctx, 0);
    uint32_t count = (uint32_t)wah_param_i32(ctx, 1);
    uint32_t records = (uint32_t)wah_param_i32(ctx, 2);
    uint32_t arg = (uint32_t)wah_param_i32(ctx, 3);
    uint32_t n = (uint32_t)wah_param_i32(ctx, 4);

    if (cls >= app->mod->num_classes) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M120
    if (inst->is_task && cls <= inst->cls) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M121

    uint8_t *wmem = NULL; uint64_t wsize = 0;
    if (!daqr_get_work_mem(inst, &wmem, &wsize)) { wah_trap(ctx, WAH_ERROR_TRAP); return; }
    uint64_t rec_bytes = (uint64_t)count * 12;
    if ((uint64_t)records + rec_bytes > wsize) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M122

    bool is_gang = (app->mod->task_slots[cls] & 0x80u) != 0;
    uint32_t max_slots = app->mod->task_slots[cls] & 0x7Fu;
    if (!is_gang && inst->ungiven_count > 0) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M126

    // M156: if n != 0, spawns of class `cls` by `inst` of tasks not all taken < task_slots[cls]
    if (n != 0) {
        uint32_t active_spawns = 0;
        for (size_t hi = 0; hi < inst->handle_count; hi++) {
            if (inst->handles[hi].cls != cls) continue;
            bool any_untaken = false;
            for (size_t ti = 0; ti < inst->handles[hi].count; ti++) {
                if (inst->handles[hi].tasks[ti]->state != DAQR_TASK_TAKEN) { any_untaken = true; break; }
            }
            if (any_untaken) active_spawns++;
        }
        if (active_spawns >= max_slots) { wah_trap(ctx, WAH_ERROR_TRAP); return; }
    }

    // Read region records (M123, M124)
    daqr_region_t *regs = NULL;
    if (count > 0) {
        regs = (daqr_region_t *)daqr_calloc(count, sizeof(daqr_region_t));
        if (!regs) { wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return; }
        for (uint32_t i = 0; i < count; i++) {
            uint32_t src = daqr_load_u32le(wmem + records + i * 12);
            uint32_t rlen = daqr_load_u32le(wmem + records + i * 12 + 4);
            uint32_t dst = daqr_load_u32le(wmem + records + i * 12 + 8);
            if ((uint64_t)src + rlen > wsize || (uint64_t)dst + rlen > (UINT64_C(1) << 32)) {
                for (uint32_t j = 0; j < i; j++) free(regs[j].data);
                free(regs);
                wah_trap(ctx, WAH_ERROR_TRAP); return;
            }
            regs[i].dst = dst;
            regs[i].len = rlen;
            if (rlen > 0) {
                regs[i].data = (uint8_t *)daqr_malloc(rlen);
                if (!regs[i].data) {
                    for (uint32_t j = 0; j < i; j++) free(regs[j].data);
                    free(regs);
                    wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return;
                }
                memcpy(regs[i].data, wmem + src, rlen);
            }
        }
        // Register batch for cleanup
        if (app->reg_batch_count == app->reg_batch_cap) {
            size_t nc = app->reg_batch_cap ? app->reg_batch_cap * 2 : 8;
            void *nb = daqr_realloc_array(app->reg_batches, nc, sizeof(*app->reg_batches));
            if (!nb) {
                for (uint32_t j = 0; j < count; j++) free(regs[j].data);
                free(regs); wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return;
            }
            app->reg_batches = nb; app->reg_batch_cap = nc;
        }
        app->reg_batches[app->reg_batch_count].regs = regs;
        app->reg_batches[app->reg_batch_count].cnt = count;
        app->reg_batch_count++;
    }

    // Create handle
    if (inst->handle_count == inst->handle_cap) {
        size_t nc = inst->handle_cap ? inst->handle_cap * 2 : 8;
        daqr_handle_t *nh = (daqr_handle_t *)daqr_realloc_array(inst->handles, nc, sizeof(daqr_handle_t));
        if (!nh) { wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return; }
        inst->handles = nh; inst->handle_cap = nc;
    }
    uint32_t hidx = (uint32_t)inst->handle_count++;
    daqr_handle_t *h = &inst->handles[hidx];
    *h = (daqr_handle_t){0};
    h->cls = cls;
    h->count = n;
    if (n > 0) {
        h->tasks = (daqr_inst_t **)daqr_calloc(n, sizeof(daqr_inst_t *));
        if (!h->tasks) { wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return; }
    }

    daqr_unit_t *gang_unit = NULL;
    if (is_gang) {
        gang_unit = (daqr_unit_t *)daqr_calloc(1, sizeof(daqr_unit_t));
        if (!gang_unit) { wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return; }
        gang_unit->cls = cls;
        gang_unit->is_gang = true;
        gang_unit->spawner = inst;
        gang_unit->budget.limit = app->task_limits[cls];
        gang_unit->task_count = n;
        gang_unit->tasks = h->tasks;
        h->gang_unit = gang_unit;
        // M125: give ungiven channels to this gang
        for (size_t ci = 0; ci < inst->ungiven_count; ci++) {
            app->chans[inst->ungiven_chans[ci]].owner = gang_unit;
        }
        inst->ungiven_count = 0;
        if (n > 0) {
            if (app->unit_count == app->unit_cap) {
                size_t nc = app->unit_cap ? app->unit_cap * 2 : 8;
                daqr_unit_t **nu = (daqr_unit_t **)daqr_realloc_array(app->units, nc, sizeof(daqr_unit_t *));
                if (!nu) { wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return; }
                app->units = nu; app->unit_cap = nc;
            }
            app->units[app->unit_count++] = gang_unit;
        } else {
            // 0-task gang: immediately done, not held, channels owned by it stay owned
            gang_unit->started = true;
            gang_unit->finished = true;
            gang_unit->held = false;
            if (app->unit_count == app->unit_cap) {
                size_t nc = app->unit_cap ? app->unit_cap * 2 : 8;
                daqr_unit_t **nu = (daqr_unit_t **)daqr_realloc_array(app->units, nc, sizeof(daqr_unit_t *));
                if (!nu) { wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return; }
                app->units = nu; app->unit_cap = nc;
            }
            app->units[app->unit_count++] = gang_unit;
        }
    }

    for (uint32_t i = 0; i < n; i++) {
        daqr_inst_t *t = (daqr_inst_t *)daqr_calloc(1, sizeof(daqr_inst_t));
        if (!t) { wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return; }
        t->app = app;
        t->is_task = true;
        t->cls = cls;
        t->state = DAQR_TASK_PENDING;
        t->regions = regs;
        t->region_count = count;
        t->arg = arg;
        t->idx = i;
        h->tasks[i] = t;

        if (app->all_task_count == app->all_task_cap) {
            size_t nc = app->all_task_cap ? app->all_task_cap * 2 : 16;
            daqr_inst_t **nt = (daqr_inst_t **)daqr_realloc_array(app->all_tasks, nc, sizeof(daqr_inst_t *));
            if (!nt) { wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return; }
            app->all_tasks = nt; app->all_task_cap = nc;
        }
        app->all_tasks[app->all_task_count++] = t;

        if (is_gang) {
            t->unit = gang_unit;
            t->budget = &gang_unit->budget;
        } else {
            daqr_unit_t *u = (daqr_unit_t *)daqr_calloc(1, sizeof(daqr_unit_t));
            if (!u) { wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return; }
            u->cls = cls;
            u->is_gang = false;
            u->spawner = inst;
            u->budget.limit = app->task_limits[cls];
            u->task_count = 1;
            u->tasks = &h->tasks[i];
            t->unit = u;
            t->budget = &u->budget;
            if (app->unit_count == app->unit_cap) {
                size_t nc = app->unit_cap ? app->unit_cap * 2 : 8;
                daqr_unit_t **nu = (daqr_unit_t **)daqr_realloc_array(app->units, nc, sizeof(daqr_unit_t *));
                if (!nu) { wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return; }
                app->units = nu; app->unit_cap = nc;
            }
            app->units[app->unit_count++] = u;
        }
    }
    app->made_progress = true;
    wah_return_i32(ctx, (int32_t)hidx);
}

static void daqr_hf_result(wah_call_context_t *ctx, void *ud) {
    (void)ud;
    daqr_inst_t *inst = (daqr_inst_t *)wah_exec_userdata(ctx);
    if (!inst->is_task) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M128
    uint32_t ptr = (uint32_t)wah_param_i32(ctx, 0);
    uint32_t len = (uint32_t)wah_param_i32(ctx, 1);
    uint8_t *wmem = NULL; uint64_t wsize = 0;
    if (!daqr_get_work_mem(inst, &wmem, &wsize) || (uint64_t)ptr + len > wsize) {
        wah_trap(ctx, WAH_ERROR_TRAP); return; // M129
    }
    uint8_t *nr = len ? (uint8_t *)daqr_malloc(len) : NULL;
    if (len && !nr) { wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return; }
    if (len) memcpy(nr, wmem + ptr, len);
    free(inst->result);
    inst->result = nr;
    inst->result_len = len; // M130
}

static void daqr_hf_join(wah_call_context_t *ctx, void *ud) {
    (void)ud;
    daqr_inst_t *inst = (daqr_inst_t *)wah_exec_userdata(ctx);
    daqr_app_t *app = inst->app;
    uint32_t hidx = (uint32_t)wah_param_i32(ctx, 0);
    uint32_t tidx = (uint32_t)wah_param_i32(ctx, 1);
    if (hidx >= inst->handle_count || tidx >= inst->handles[hidx].count) {
        wah_trap(ctx, WAH_ERROR_TRAP); return; // M131
    }
    daqr_inst_t *t = inst->handles[hidx].tasks[tidx];
    if (t->state == DAQR_TASK_TAKEN) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M131
    if (t->state == DAQR_TASK_FAILED) {
        inst->fail_err = t->fail_err;
        wah_trap(ctx, (t->fail_err == DAQR_ERROR_RESOURCE) ? WAH_ERROR_TOO_LARGE : WAH_ERROR_TRAP); // M132
        return;
    }
    if (t->state == DAQR_TASK_DONE) {
        wah_return_i32(ctx, (int32_t)t->result_len); // M133
        return;
    }
    // M155: if its unit is pending, earlier pending/held units of same class spawned by inst must be < task_slots
    if (!t->unit->started) {
        uint32_t max_slots = app->mod->task_slots[t->cls] & 0x7Fu;
        uint32_t earlier = 0;
        for (size_t ui = 0; ui < app->unit_count; ui++) {
            daqr_unit_t *u = app->units[ui];
            if (u == t->unit) break;
            if (u->cls == t->cls && u->spawner == inst && (!u->started || u->held)) earlier++;
        }
        if (earlier >= max_slots) { wah_trap(ctx, WAH_ERROR_TRAP); return; }
    }
    inst->waiting = true;
    wah_suspend(ctx);
}

static void daqr_hf_take(wah_call_context_t *ctx, void *ud) {
    (void)ud;
    daqr_inst_t *inst = (daqr_inst_t *)wah_exec_userdata(ctx);
    daqr_app_t *app = inst->app;
    uint32_t hidx = (uint32_t)wah_param_i32(ctx, 0);
    uint32_t tidx = (uint32_t)wah_param_i32(ctx, 1);
    uint32_t dst = (uint32_t)wah_param_i32(ctx, 2);
    uint32_t len = (uint32_t)wah_param_i32(ctx, 3);
    if (hidx >= inst->handle_count || tidx >= inst->handles[hidx].count) {
        wah_trap(ctx, WAH_ERROR_TRAP); return;
    }
    daqr_inst_t *t = inst->handles[hidx].tasks[tidx];
    if (t->state != DAQR_TASK_DONE) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M134
    if (len > t->result_len) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M135
    uint8_t *wmem = NULL; uint64_t wsize = 0;
    if (!daqr_get_work_mem(inst, &wmem, &wsize) || (uint64_t)dst + len > wsize) {
        wah_trap(ctx, WAH_ERROR_TRAP); return; // M136
    }
    if (len) memcpy(wmem + dst, t->result, len); // M137
    free(t->result); t->result = NULL; t->result_len = 0;
    t->state = DAQR_TASK_TAKEN;
    app->made_progress = true;
    // Check if unit is no longer held (M154)
    daqr_unit_t *u = t->unit;
    if (u->held) {
        bool all_taken = true;
        for (size_t i = 0; i < u->task_count; i++) {
            if (u->tasks[i]->state != DAQR_TASK_TAKEN) { all_taken = false; break; }
        }
        if (all_taken) {
            u->held = false;
            if (app->class_held[u->cls] > 0) app->class_held[u->cls]--;
        }
    }
}

static bool daqr_take_chan_end(daqr_inst_t *inst, uint32_t cid, bool is_sender, daqr_channel_t **out_ch) {
    daqr_app_t *app = inst->app;
    if (cid >= app->chan_count) return false; // M138
    daqr_channel_t *ch = &app->chans[cid];
    if (!ch->owner) return false; // M139
    // M140: inst must be a task of owner or the spawner of owner
    bool member = (inst == ch->owner->spawner);
    if (!member) {
        for (size_t i = 0; i < ch->owner->task_count; i++) {
            if (ch->owner->tasks[i] == inst) { member = true; break; }
        }
    }
    if (!member) return false;
    daqr_inst_t **my_end = is_sender ? &ch->sender : &ch->receiver;
    daqr_inst_t *other_end = is_sender ? ch->receiver : ch->sender;
    if (other_end == inst) return false; // M141
    if (*my_end == NULL) *my_end = inst;
    else if (*my_end != inst) return false; // M142
    *out_ch = ch;
    return true;
}

static void daqr_hf_chan(wah_call_context_t *ctx, void *ud) {
    (void)ud;
    daqr_inst_t *inst = (daqr_inst_t *)wah_exec_userdata(ctx);
    daqr_app_t *app = inst->app;
    uint32_t cap = (uint32_t)wah_param_i32(ctx, 0);
    if (cap < 1) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M143
    if (app->chan_count == app->chan_cap) {
        size_t nc = app->chan_cap ? app->chan_cap * 2 : 8;
        daqr_channel_t *nch = (daqr_channel_t *)daqr_realloc_array(app->chans, nc, sizeof(daqr_channel_t));
        if (!nch) { wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return; }
        app->chans = nch; app->chan_cap = nc;
    }
    uint32_t cid = (uint32_t)app->chan_count++;
    app->chans[cid] = (daqr_channel_t){0};
    app->chans[cid].cap = cap;
    if (inst->ungiven_count == inst->ungiven_cap) {
        size_t nc = inst->ungiven_cap ? inst->ungiven_cap * 2 : 8;
        uint32_t *nu = (uint32_t *)daqr_realloc_array(inst->ungiven_chans, nc, sizeof(uint32_t));
        if (!nu) { wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return; }
        inst->ungiven_chans = nu; inst->ungiven_cap = nc;
    }
    inst->ungiven_chans[inst->ungiven_count++] = cid;
    wah_return_i32(ctx, (int32_t)cid); // M144
}

static void daqr_hf_send(wah_call_context_t *ctx, void *ud) {
    (void)ud;
    daqr_inst_t *inst = (daqr_inst_t *)wah_exec_userdata(ctx);
    uint32_t cid = (uint32_t)wah_param_i32(ctx, 0);
    uint32_t ptr = (uint32_t)wah_param_i32(ctx, 1);
    uint32_t len = (uint32_t)wah_param_i32(ctx, 2);
    daqr_channel_t *ch = NULL;
    if (!daqr_take_chan_end(inst, cid, true, &ch)) { wah_trap(ctx, WAH_ERROR_TRAP); return; }
    if (ch->closed) { wah_trap(ctx, WAH_ERROR_TRAP); return; } // M145
    uint8_t *wmem = NULL; uint64_t wsize = 0;
    if (!daqr_get_work_mem(inst, &wmem, &wsize) || (uint64_t)ptr + len > wsize) {
        wah_trap(ctx, WAH_ERROR_TRAP); return; // M146
    }
    if (ch->q_len >= ch->cap) { // M147: wait
        inst->waiting = true;
        wah_suspend(ctx);
        return;
    }
    // M82: charge gang's task limit for queued message bytes (max(len, 1))
    uint64_t charge = len ? (uint64_t)len : 1;
    daqr_budget_t *gb = &ch->owner->budget;
    uint64_t used = daqr_budget_used(gb);
    if (used > gb->limit || charge > gb->limit - used) {
        gb->exceeded = true;
        inst->fail_err = DAQR_ERROR_RESOURCE;
        wah_trap(ctx, WAH_ERROR_TOO_LARGE);
        return;
    }
    if (ch->q_len == ch->q_cap) {
        size_t nc = ch->q_cap ? ch->q_cap * 2 : 4;
        daqr_chan_msg_t *nq = (daqr_chan_msg_t *)daqr_calloc(nc, sizeof(daqr_chan_msg_t));
        if (!nq) { wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return; }
        for (size_t i = 0; i < ch->q_len; i++) nq[i] = ch->q[(ch->q_head + i) % ch->q_cap];
        free(ch->q); ch->q = nq; ch->q_head = 0; ch->q_cap = nc;
    }
    uint8_t *md = len ? (uint8_t *)daqr_malloc(len) : NULL;
    if (len && !md) { wah_trap(ctx, WAH_ERROR_OUT_OF_MEMORY); return; }
    if (len) memcpy(md, wmem + ptr, len);
    size_t tail = (ch->q_head + ch->q_len) % ch->q_cap;
    ch->q[tail].data = md;
    ch->q[tail].len = len;
    ch->q_len++;
    gb->chan_bytes += charge;
    inst->app->made_progress = true;
}

static void daqr_hf_recv(wah_call_context_t *ctx, void *ud) {
    (void)ud;
    daqr_inst_t *inst = (daqr_inst_t *)wah_exec_userdata(ctx);
    uint32_t cid = (uint32_t)wah_param_i32(ctx, 0);
    uint32_t dst = (uint32_t)wah_param_i32(ctx, 1);
    uint32_t cap = (uint32_t)wah_param_i32(ctx, 2);
    daqr_channel_t *ch = NULL;
    if (!daqr_take_chan_end(inst, cid, false, &ch)) { wah_trap(ctx, WAH_ERROR_TRAP); return; }
    if (ch->q_len == 0) {
        if (ch->closed) { wah_return_i32(ctx, -1); return; } // M148
        inst->waiting = true;
        wah_suspend(ctx);
        return;
    }
    daqr_chan_msg_t *m = &ch->q[ch->q_head];
    if (m->len > cap) { // M149: leave queued, return length
        wah_return_i32(ctx, (int32_t)m->len);
        return;
    }
    uint8_t *wmem = NULL; uint64_t wsize = 0;
    if (!daqr_get_work_mem(inst, &wmem, &wsize) || (uint64_t)dst + m->len > wsize) {
        wah_trap(ctx, WAH_ERROR_TRAP); return; // M150
    }
    if (m->len) memcpy(wmem + dst, m->data, m->len); // M151
    uint32_t ret = (uint32_t)m->len;
    uint64_t charge = m->len ? (uint64_t)m->len : 1;
    free(m->data); m->data = NULL; m->len = 0;
    ch->q_head = (ch->q_head + 1) % ch->q_cap;
    ch->q_len--;
    if (ch->owner->budget.chan_bytes >= charge) ch->owner->budget.chan_bytes -= charge;
    else ch->owner->budget.chan_bytes = 0;
    inst->app->made_progress = true;
    wah_return_i32(ctx, (int32_t)ret);
}

static void daqr_hf_close(wah_call_context_t *ctx, void *ud) {
    (void)ud;
    daqr_inst_t *inst = (daqr_inst_t *)wah_exec_userdata(ctx);
    uint32_t cid = (uint32_t)wah_param_i32(ctx, 0);
    daqr_channel_t *ch = NULL;
    if (!daqr_take_chan_end(inst, cid, true, &ch)) { wah_trap(ctx, WAH_ERROR_TRAP); return; }
    ch->closed = true; // M152
    inst->app->made_progress = true;
}

static daqr_error_t daqr_instantiate_inst(daqr_inst_t *inst) {
    daqr_app_t *app = inst->app;
    const daqr_wasm_mod_t *m = app->mod;
    wah_error_t werr = wah_new_module(&inst->host_mod, NULL);
    if (werr != WAH_OK) return DAQR_ERROR_OOM;
    inst->host_mod_init = true;

    // Export host functions
    wah_export_func(&inst->host_mod, "aqr_heartbeat", "() -> ()", daqr_hf_heartbeat, NULL, NULL);
    wah_export_func(&inst->host_mod, "aqr_log", "(i32, i32) -> ()", daqr_hf_log, NULL, NULL);
    if (m->is_part) {
        wah_export_func(&inst->host_mod, "aqr_request", "(i32, i64) -> ()", daqr_hf_request, NULL, NULL);
        wah_export_func(&inst->host_mod, "aqr_release", "(i32, i64) -> ()", daqr_hf_release, NULL, NULL);
        wah_export_func(&inst->host_mod, "aqr_commit", "(i32, i64) -> ()", daqr_hf_commit, NULL, NULL);
    }
    wah_export_func(&inst->host_mod, "aqr_spawn", "(i32, i32, i32, i32, i32) -> (i32)", daqr_hf_spawn, NULL, NULL);
    wah_export_func(&inst->host_mod, "aqr_result", "(i32, i32) -> ()", daqr_hf_result, NULL, NULL);
    wah_export_func(&inst->host_mod, "aqr_join", "(i32, i32) -> (i32)", daqr_hf_join, NULL, NULL);
    wah_export_func(&inst->host_mod, "aqr_take", "(i32, i32, i32, i32) -> ()", daqr_hf_take, NULL, NULL);
    wah_export_func(&inst->host_mod, "aqr_chan", "(i32) -> (i32)", daqr_hf_chan, NULL, NULL);
    wah_export_func(&inst->host_mod, "aqr_send", "(i32, i32, i32) -> ()", daqr_hf_send, NULL, NULL);
    wah_export_func(&inst->host_mod, "aqr_recv", "(i32, i32, i32) -> (i32)", daqr_hf_recv, NULL, NULL);
    wah_export_func(&inst->host_mod, "aqr_close", "(i32) -> ()", daqr_hf_close, NULL, NULL);

    // Export memories (M80 for app instance, M112..M113 for tasks)
    if (m->has_work_mem) {
        uint64_t wmin = m->work_min_pages;
        if (inst->is_task) {
            uint64_t max_end = 0;
            for (size_t i = 0; i < inst->region_count; i++) {
                uint64_t end = (uint64_t)inst->regions[i].dst + inst->regions[i].len;
                if (end > max_end) max_end = end;
            }
            uint64_t reg_pages = daqr_pages_for_len(max_end);
            if (reg_pages > wmin) wmin = reg_pages;
            if (m->work_max_pages != UINT64_MAX && wmin > m->work_max_pages) return DAQR_ERROR_INVALID;
        }
        werr = wah_export_memory(&inst->host_mod, "aqr_memory", wmin, m->work_max_pages);
        if (werr != WAH_OK) return DAQR_ERROR_INVALID;
    }
    if (m->has_params_mem) {
        uint64_t p = inst->is_task ? 0 : daqr_pages_for_len(app->params.len);
        werr = wah_export_memory64(&inst->host_mod, "aqr_params", p, p);
        if (werr != WAH_OK) return DAQR_ERROR_INVALID;
    }
    for (size_t i = 0; i < m->res_mem_count; i++) {
        char name[32];
        snprintf(name, sizeof(name), "aqr_resource%u", m->res_mems[i].id);
        uint64_t p = inst->is_task ? 0 : daqr_pages_for_len(app->resources[m->res_mems[i].id].len);
        werr = wah_export_memory64(&inst->host_mod, name, p, p);
        if (werr != WAH_OK) return DAQR_ERROR_INVALID;
    }
    for (size_t i = 0; i < m->in_mem_count; i++) {
        char name[32];
        uint32_t k = m->in_mems[i].id;
        snprintf(name, sizeof(name), "aqr_input%u", k);
        uint64_t p = 0;
        if (!inst->is_task) {
            p = daqr_pages_for_len(app->inputs[k].len);
            if (m->is_part && m->in_mems[i].window_pages != UINT64_MAX && p > m->in_mems[i].window_pages)
                p = m->in_mems[i].window_pages;
            app->in_win_bytes[k] = p * 65536;
        }
        werr = wah_export_memory64(&inst->host_mod, name, p, p);
        if (werr != WAH_OK) return DAQR_ERROR_INVALID;
    }
    for (size_t i = 0; i < m->out_mem_count; i++) {
        char name[32];
        uint32_t j = m->out_mems[i].id;
        snprintf(name, sizeof(name), "aqr_output%u", j);
        uint64_t p = 0;
        if (!inst->is_task) {
            p = daqr_pages_for_len(app->out_sizes[j]);
            if (m->is_part && m->out_mems[i].window_pages != UINT64_MAX && p > m->out_mems[i].window_pages)
                p = m->out_mems[i].window_pages;
            app->out_win_bytes[j] = p * 65536;
        }
        werr = wah_export_memory64(&inst->host_mod, name, p, p);
        if (werr != WAH_OK) return DAQR_ERROR_INVALID;
    }

    wah_limiter_t mem_lim = { daqr_mem_limiter_grow, daqr_mem_limiter_fail, daqr_mem_limiter_release, inst };
    wah_limiter_t tbl_lim = { daqr_tbl_limiter_grow, daqr_tbl_limiter_fail, daqr_tbl_limiter_release, inst };
    wah_exec_options_t eopts = {0};
    eopts.limits.max_stack_bytes = 2 * 1024 * 1024;
    eopts.limits.deadline_us = app->deadline_us;
    eopts.userdata = inst;
    eopts.memory_limiter = &mem_lim;
    eopts.table_limiter = &tbl_lim;

    werr = wah_new_exec_context(&inst->ctx, &m->wmod, &eopts);
    if (werr != WAH_OK) return inst->budget->exceeded ? DAQR_ERROR_RESOURCE : DAQR_ERROR_OOM;
    inst->ctx_init = true;

    werr = wah_link_module(&inst->ctx, "aqr", &inst->host_mod);
    if (werr != WAH_OK) return DAQR_ERROR_INVALID;

    werr = wah_instantiate(&inst->ctx);
    if (werr != WAH_OK) {
        if (inst->budget->exceeded || werr == WAH_ERROR_OUT_OF_MEMORY || werr == WAH_ERROR_TOO_LARGE)
            return DAQR_ERROR_RESOURCE;
        return DAQR_ERROR_INVALID;
    }

    // Initialize memory contents
    if (!inst->is_task) {
        if (m->has_params_mem && app->params.len > 0) {
            uint8_t *d = NULL; uint64_t s = 0;
            wah_memory_data(&inst->ctx, m->params_mem_idx, &d, &s);
            memcpy(d, app->params.data, app->params.len);
        }
        for (size_t i = 0; i < m->res_mem_count; i++) {
            uint32_t rid = m->res_mems[i].id;
            if (app->resources[rid].len > 0) {
                uint8_t *d = NULL; uint64_t s = 0;
                wah_memory_data(&inst->ctx, m->res_mems[i].mem_idx, &d, &s);
                memcpy(d, app->resources[rid].data, app->resources[rid].len);
            }
        }
        if (!m->is_part) {
            for (size_t i = 0; i < m->in_mem_count; i++) {
                uint32_t kid = m->in_mems[i].id;
                if (app->inputs[kid].len > 0) {
                    uint8_t *d = NULL; uint64_t s = 0;
                    wah_memory_data(&inst->ctx, m->in_mems[i].mem_idx, &d, &s);
                    memcpy(d, app->inputs[kid].data, app->inputs[kid].len);
                }
            }
        }
    } else if (inst->region_count > 0 && m->has_work_mem) {
        // M114: write regions in order AFTER instantiation
        uint8_t *d = NULL; uint64_t s = 0;
        wah_memory_data(&inst->ctx, m->work_mem_idx, &d, &s);
        for (size_t i = 0; i < inst->region_count; i++) {
            if (inst->regions[i].len > 0) {
                memcpy(d + inst->regions[i].dst, inst->regions[i].data, inst->regions[i].len);
            }
        }
    }
    return DAQR_OK;
}

static void daqr_close_sender_chans(daqr_inst_t *inst) {
    daqr_app_t *app = inst->app;
    for (size_t i = 0; i < app->chan_count; i++) {
        if (app->chans[i].sender == inst) app->chans[i].closed = true; // M111
    }
}

static bool daqr_check_inst_exit(daqr_inst_t *inst) {
    // M90, M91, M117, M118: every task spawned must be taken, every channel made must be given
    if (inst->ungiven_count > 0) return false;
    for (size_t hi = 0; hi < inst->handle_count; hi++) {
        for (size_t ti = 0; ti < inst->handles[hi].count; ti++) {
            if (inst->handles[hi].tasks[ti]->state != DAQR_TASK_TAKEN) return false;
        }
    }
    return true;
}

static void daqr_free_inst_exec(daqr_inst_t *inst) {
    if (inst->ctx_init) { wah_free_exec_context(&inst->ctx); inst->ctx_init = false; }
    if (inst->host_mod_init) { wah_free_module(&inst->host_mod); inst->host_mod_init = false; }
}

static daqr_error_t daqr_apply_module(const daqr_wasm_mod_t *mod,
                                      const daqr_bytes_t *inputs, size_t num_inputs,
                                      const daqr_bytes_t *resources, size_t num_resources,
                                      daqr_bytes_t params,
                                      const uint64_t *out_sizes, size_t num_outputs,
                                      uint64_t mem_limit,
                                      const uint64_t *task_limits, size_t num_task_limits,
                                      uint64_t max_minimal_bound, uint64_t deadline_us,
                                      daqr_bytes_t **out_results) {
    DAQR_ENSURE(num_outputs >= 1, DAQR_ERROR_INVALID); // M75
    DAQR_ENSURE(num_task_limits == mod->num_classes, DAQR_ERROR_INVALID); // M76
    for (size_t i = 0; i < mod->res_mem_count; i++)
        DAQR_ENSURE(mod->res_mems[i].id < num_resources, DAQR_ERROR_INVALID); // M77
    for (size_t i = 0; i < mod->in_mem_count; i++)
        DAQR_ENSURE(mod->in_mems[i].id < num_inputs, DAQR_ERROR_INVALID); // M78
    for (size_t i = 0; i < mod->out_mem_count; i++)
        DAQR_ENSURE(mod->out_mems[i].id < num_outputs, DAQR_ERROR_INVALID); // M79

    // M84, M85: verify entry point signature: (1 + num_resources + num_inputs + num_outputs) i64s -> ()
    uint64_t expected_params = 1 + (uint64_t)num_resources + (uint64_t)num_inputs + (uint64_t)num_outputs;
    wah_func_desc_t efd;
    DAQR_ENSURE(wah_module_function(&mod->wmod, mod->entry_func_idx, &efd) == WAH_OK, DAQR_ERROR_INVALID);
    DAQR_ENSURE(efd.param_count == expected_params && efd.result_count == 0, DAQR_ERROR_INVALID);
    for (uint32_t i = 0; i < efd.param_count; i++) {
        DAQR_ENSURE(efd.param_types[i] == WAH_TYPE_I64, DAQR_ERROR_INVALID);
    }

    // M96: minimal bound check
    uint64_t min_bound = mem_limit;
    for (size_t i = 0; i < num_task_limits; i++) {
        DAQR_ENSURE(daqr_add_u64(min_bound, task_limits[i], &min_bound), DAQR_ERROR_RESOURCE);
    }
    DAQR_ENSURE(min_bound <= max_minimal_bound, DAQR_ERROR_RESOURCE);

    daqr_app_t app = {0};
    app.mod = mod;
    app.inputs = inputs; app.num_inputs = num_inputs;
    app.resources = resources; app.num_resources = num_resources;
    app.params = params;
    app.out_sizes = out_sizes; app.num_outputs = num_outputs;
    app.task_limits = task_limits;
    app.deadline_us = deadline_us;
    app.app_budget.limit = mem_limit;

    daqr_error_t err = DAQR_OK;
    if (num_inputs > 0) {
        app.in_lo = (uint64_t *)daqr_calloc(num_inputs, sizeof(uint64_t));
        app.in_hi = (uint64_t *)daqr_calloc(num_inputs, sizeof(uint64_t));
        app.in_win_bytes = (uint64_t *)daqr_calloc(num_inputs, sizeof(uint64_t));
        DAQR_ENSURE_GOTO(app.in_lo && app.in_hi && app.in_win_bytes, DAQR_ERROR_OOM, cleanup);
    }
    app.outputs = (daqr_buf_t *)daqr_calloc(num_outputs, sizeof(daqr_buf_t));
    app.out_win_bytes = (uint64_t *)daqr_calloc(num_outputs, sizeof(uint64_t));
    DAQR_ENSURE_GOTO(app.outputs && app.out_win_bytes, DAQR_ERROR_OOM, cleanup);
    if (mod->num_classes > 0) {
        app.class_running = (size_t *)daqr_calloc(mod->num_classes, sizeof(size_t));
        app.class_held = (size_t *)daqr_calloc(mod->num_classes, sizeof(size_t));
        DAQR_ENSURE_GOTO(app.class_running && app.class_held, DAQR_ERROR_OOM, cleanup);
    }

    app.root = (daqr_inst_t *)daqr_calloc(1, sizeof(daqr_inst_t));
    DAQR_ENSURE_GOTO(app.root != NULL, DAQR_ERROR_OOM, cleanup);
    app.root->app = &app;
    app.root->is_task = false;
    app.root->budget = &app.app_budget;
    app.root->state = DAQR_TASK_RUNNING;

    DAQR_CHECK_GOTO(daqr_instantiate_inst(app.root), cleanup);

    // Prepare entry point arguments (M84)
    wah_value_t *eargs = (wah_value_t *)daqr_calloc((size_t)expected_params, sizeof(wah_value_t));
    DAQR_ENSURE_GOTO(eargs != NULL, DAQR_ERROR_OOM, cleanup);
    size_t ai = 0;
    eargs[ai++].i64 = (int64_t)params.len;
    for (size_t i = 0; i < num_resources; i++) eargs[ai++].i64 = (int64_t)resources[i].len;
    for (size_t i = 0; i < num_inputs; i++) eargs[ai++].i64 = (int64_t)inputs[i].len;
    for (size_t i = 0; i < num_outputs; i++) eargs[ai++].i64 = (int64_t)out_sizes[i];

    wah_error_t werr = wah_start(&app.root->ctx, mod->entry_func_idx, eargs, (uint32_t)expected_params);
    free(eargs);
    DAQR_ENSURE_GOTO(werr == WAH_OK, DAQR_ERROR_INVALID, cleanup);

    // Cooperative scheduling loop (drives root + all running tasks via WAH JIT + wah_suspend/wah_resume)
    while (app.root->state == DAQR_TASK_RUNNING) {
        app.made_progress = false;

        // 1. Start pending units in spawn order as concurrency (1 per class) & task_slots allow
        for (size_t ui = 0; ui < app.unit_count; ui++) {
            daqr_unit_t *u = app.units[ui];
            if (u->started) continue;
            uint32_t max_slots = mod->task_slots[u->cls] & 0x7Fu;
            if (app.class_running[u->cls] < 1 && app.class_held[u->cls] < max_slots) {
                u->started = true;
                u->held = (u->task_count > 0);
                if (u->held) {
                    app.class_running[u->cls]++;
                    app.class_held[u->cls]++;
                }
                for (size_t ti = 0; ti < u->task_count; ti++) {
                    daqr_inst_t *t = u->tasks[ti];
                    t->state = DAQR_TASK_RUNNING;
                    daqr_error_t ie = daqr_instantiate_inst(t);
                    if (ie != DAQR_OK) {
                        t->state = DAQR_TASK_FAILED;
                        t->fail_err = ie;
                        daqr_close_sender_chans(t);
                        daqr_free_inst_exec(t);
                    } else {
                        wah_value_t targs[2] = { {.i32 = (int32_t)t->arg}, {.i32 = (int32_t)t->idx} };
                        if (wah_start(&t->ctx, mod->task_func_idx, targs, 2) != WAH_OK) {
                            t->state = DAQR_TASK_FAILED;
                            t->fail_err = DAQR_ERROR_INVALID;
                            daqr_close_sender_chans(t);
                            daqr_free_inst_exec(t);
                        }
                    }
                }
                // Check if all tasks in unit already failed during startup
                bool any_run = false;
                for (size_t ti = 0; ti < u->task_count; ti++) {
                    if (u->tasks[ti]->state == DAQR_TASK_RUNNING) { any_run = true; break; }
                }
                if (!any_run && !u->finished) {
                    u->finished = true;
                    if (app.class_running[u->cls] > 0) app.class_running[u->cls]--;
                }
                app.made_progress = true;
            }
        }

        // 2. Step root and all running tasks
        for (size_t pass = 0; pass <= app.all_task_count; pass++) {
            daqr_inst_t *cur = (pass == 0) ? app.root : app.all_tasks[pass - 1];
            if (cur->state != DAQR_TASK_RUNNING) continue;
            cur->waiting = false;
            wah_error_t r = wah_resume(&cur->ctx);
            if (r == WAH_OK) {
                wah_finish(&cur->ctx, NULL, 0, NULL);
                daqr_close_sender_chans(cur);
                if (!daqr_check_inst_exit(cur)) {
                    cur->state = DAQR_TASK_FAILED;
                    cur->fail_err = DAQR_ERROR_INVALID; // M90, M91, M117, M118
                } else {
                    cur->state = DAQR_TASK_DONE;
                }
                if (cur->is_task) {
                    daqr_free_inst_exec(cur);
                    daqr_unit_t *u = cur->unit;
                    bool any_run = false;
                    for (size_t ti = 0; ti < u->task_count; ti++) {
                        if (u->tasks[ti]->state == DAQR_TASK_RUNNING) { any_run = true; break; }
                    }
                    if (!any_run && !u->finished) {
                        u->finished = true;
                        if (app.class_running[u->cls] > 0) app.class_running[u->cls]--;
                    }
                }
                app.made_progress = true;
            } else if (r == WAH_STATUS_YIELDED) {
                if (!cur->waiting) {
                    // Deadline expired!
                    cur->state = DAQR_TASK_FAILED;
                    cur->fail_err = DAQR_ERROR_RESOURCE;
                    daqr_close_sender_chans(cur);
                    if (cur->is_task) daqr_free_inst_exec(cur);
                    app.made_progress = true;
                }
            } else {
                // Trapped or error
                cur->state = DAQR_TASK_FAILED;
                if (cur->fail_err == DAQR_OK) {
                    if (cur->budget->exceeded || r == WAH_ERROR_OUT_OF_MEMORY || r == WAH_ERROR_TOO_LARGE)
                        cur->fail_err = DAQR_ERROR_RESOURCE;
                    else
                        cur->fail_err = DAQR_ERROR_INVALID;
                }
                daqr_close_sender_chans(cur);
                if (cur->is_task) {
                    daqr_free_inst_exec(cur);
                    daqr_unit_t *u = cur->unit;
                    bool any_run = false;
                    for (size_t ti = 0; ti < u->task_count; ti++) {
                        if (u->tasks[ti]->state == DAQR_TASK_RUNNING) { any_run = true; break; }
                    }
                    if (!any_run && !u->finished) {
                        u->finished = true;
                        if (app.class_running[u->cls] > 0) app.class_running[u->cls]--;
                    }
                }
                app.made_progress = true;
            }
            if (app.root->state != DAQR_TASK_RUNNING) break;
        }

        // Check if any task failed (M88)
        for (size_t i = 0; i < app.all_task_count; i++) {
            if (app.all_tasks[i]->state == DAQR_TASK_FAILED) {
                err = app.all_tasks[i]->fail_err;
                goto cleanup;
            }
        }
        if (app.root->state == DAQR_TASK_FAILED) {
            err = app.root->fail_err;
            goto cleanup;
        }
        if (app.root->state == DAQR_TASK_DONE) break;

        // M89: if a full scheduling round made zero progress, every active instance is waiting -> deadlock
        if (!app.made_progress) {
            err = DAQR_ERROR_INVALID;
            goto cleanup;
        }
    }

    // M92, M93: Collect outputs
    daqr_bytes_t *res = (daqr_bytes_t *)daqr_calloc(num_outputs, sizeof(daqr_bytes_t));
    DAQR_ENSURE_GOTO(res != NULL, DAQR_ERROR_OOM, cleanup);
    if (!mod->is_part) {
        for (size_t j = 0; j < num_outputs; j++) {
            uint64_t sz = out_sizes[j];
            DAQR_ENSURE_GOTO(sz <= (uint64_t)SIZE_MAX, DAQR_ERROR_RESOURCE, fail_res);
            res[j].data = (uint8_t *)daqr_calloc((size_t)sz, 1);
            DAQR_ENSURE_GOTO(res[j].data != NULL, DAQR_ERROR_OOM, fail_res);
            res[j].len = (size_t)sz;
            // If output j was imported, copy from its memory
            for (size_t oi = 0; oi < mod->out_mem_count; oi++) {
                if (mod->out_mems[oi].id == j) {
                    uint8_t *md = NULL; uint64_t ms = 0;
                    wah_memory_data(&app.root->ctx, mod->out_mems[oi].mem_idx, &md, &ms);
                    if (sz > 0 && md) memcpy(res[j].data, md, (size_t)sz);
                    break;
                }
            }
        }
    } else {
        for (size_t j = 0; j < num_outputs; j++) {
            if ((uint64_t)app.outputs[j].len != out_sizes[j]) { // M93
                err = DAQR_ERROR_INVALID;
                goto fail_res;
            }
            res[j].data = app.outputs[j].data;
            res[j].len = app.outputs[j].len;
            app.outputs[j].data = NULL;
            app.outputs[j].len = 0;
        }
    }
    *out_results = res;
    goto cleanup;

fail_res:
    for (size_t j = 0; j < num_outputs; j++) free(res[j].data);
    free(res);

cleanup:
    if (app.root) {
        daqr_free_inst_exec(app.root);
        for (size_t i = 0; i < app.root->handle_count; i++) free(app.root->handles[i].tasks);
        free(app.root->handles);
        free(app.root->ungiven_chans);
        free(app.root);
    }
    for (size_t i = 0; i < app.all_task_count; i++) {
        daqr_inst_t *t = app.all_tasks[i];
        daqr_free_inst_exec(t);
        free(t->result);
        for (size_t hi = 0; hi < t->handle_count; hi++) free(t->handles[hi].tasks);
        free(t->handles);
        free(t->ungiven_chans);
        free(t);
    }
    free(app.all_tasks);
    for (size_t i = 0; i < app.unit_count; i++) free(app.units[i]);
    free(app.units);
    for (size_t i = 0; i < app.reg_batch_count; i++) {
        for (size_t j = 0; j < app.reg_batches[i].cnt; j++) free(app.reg_batches[i].regs[j].data);
        free(app.reg_batches[i].regs);
    }
    free(app.reg_batches);
    for (size_t i = 0; i < app.chan_count; i++) {
        for (size_t j = 0; j < app.chans[i].q_len; j++)
            free(app.chans[i].q[(app.chans[i].q_head + j) % app.chans[i].q_cap].data);
        free(app.chans[i].q);
    }
    free(app.chans);
    if (app.outputs) {
        for (size_t j = 0; j < num_outputs; j++) free(app.outputs[j].data);
        free(app.outputs);
    }
    free(app.out_win_bytes);
    free(app.in_lo); free(app.in_hi); free(app.in_win_bytes);
    free(app.class_running); free(app.class_held);
    return err;
}

////////////////////////////////////////////////////////////////////////////////
// 7. Archive Model, Locator, Container, Segments, Formulas, and Interpreter ///
////////////////////////////////////////////////////////////////////////////////

static void daqr_text_free(daqr_text_t *t) {
    free(t->bytes);
    *t = (daqr_text_t){0};
}

static bool daqr_text_equal(const daqr_text_t *a, const daqr_text_t *b) {
    return a->encoding == b->encoding && a->len == b->len &&
           (a->len == 0 || memcmp(a->bytes, b->bytes, a->len) == 0);
}

static daqr_error_t daqr_text_clone(const daqr_text_t *src, daqr_text_t *dst) {
    *dst = (daqr_text_t){0};
    dst->encoding = src->encoding;
    dst->len = src->len;
    dst->bytes = (uint8_t *)daqr_malloc(src->len + 1);
    if (!dst->bytes) return DAQR_ERROR_OOM;
    if (src->len) memcpy(dst->bytes, src->bytes, src->len);
    dst->bytes[src->len] = 0;
    return DAQR_OK;
}

// S3..S10: decode entry name or link target
static daqr_error_t daqr_decode_text_field(const uint8_t *raw, size_t len, bool is_entry_name, daqr_text_t *out) {
    *out = (daqr_text_t){0};
    daqr_text_encoding_t enc;
    const uint8_t *b;
    size_t blen;
    if (len > 0 && raw[0] == 0xC1u) {
        enc = DAQR_TEXT_RAW;
        b = raw + 1;
        blen = len - 1;
    } else {
        DAQR_ENSURE(daqr_validate_utf8_or_wtf8(raw, len, true, NULL), DAQR_ERROR_INVALID); // S7, S8
        enc = DAQR_TEXT_WTF8;
        b = raw;
        blen = len;
    }
    DAQR_ENSURE(blen > 0, DAQR_ERROR_INVALID); // S9
    for (size_t i = 0; i < blen; i++) {
        DAQR_ENSURE(b[i] != 0x00u, DAQR_ERROR_INVALID);
        if (is_entry_name) DAQR_ENSURE(b[i] != 0x2Fu, DAQR_ERROR_INVALID); // S4
    }
    if (is_entry_name) {
        DAQR_ENSURE(!(blen == 1 && b[0] == '.'), DAQR_ERROR_INVALID); // S5
        DAQR_ENSURE(!(blen == 2 && b[0] == '.' && b[1] == '.'), DAQR_ERROR_INVALID);
    }
    out->encoding = enc;
    out->len = blen;
    out->bytes = (uint8_t *)daqr_malloc(blen + 1);
    if (!out->bytes) return DAQR_ERROR_OOM;
    memcpy(out->bytes, b, blen);
    out->bytes[blen] = 0;
    return DAQR_OK;
}

static void daqr_node_free(daqr_node_t *n) {
    if (!n) return;
    if (n->extra) { daqr_cbor_free(n->extra); free(n->extra); }
    for (size_t i = 0; i < n->fork_count; i++) {
        daqr_cbor_free(&n->forks[i].name);
        free(n->forks[i].content.data);
    }
    free(n->forks);
    switch (n->kind) {
        case DAQR_NODE_DIR:
            for (size_t i = 0; i < n->u.dir.count; i++) {
                daqr_text_free(&n->u.dir.children[i].name);
                daqr_node_free(n->u.dir.children[i].node);
            }
            free(n->u.dir.children);
            break;
        case DAQR_NODE_FILE:
            free(n->u.file.content.data);
            break;
        case DAQR_NODE_LINK:
            daqr_text_free(&n->u.link.target);
            break;
        case DAQR_NODE_UNKNOWN:
            free(n->u.unk.data.data);
            break;
        default:
            break;
    }
    free(n);
}

void daqr_free_archive(daqr_archive_t *arc) {
    if (!arc) return;
    daqr_node_free(arc->root);
    daqr_cbor_free(&arc->extra);
    *arc = (daqr_archive_t){0};
}

static daqr_node_t *daqr_node_new(daqr_node_kind_t kind) {
    daqr_node_t *n = (daqr_node_t *)daqr_calloc(1, sizeof(daqr_node_t));
    if (n) n->kind = kind;
    return n;
}

static daqr_error_t daqr_node_clone(const daqr_node_t *src, daqr_node_t **out) {
    daqr_node_t *dst = daqr_node_new(src->kind);
    if (!dst) return DAQR_ERROR_OOM;
    daqr_error_t err = DAQR_OK;
    if (src->extra) {
        dst->extra = (daqr_cbor_t *)daqr_calloc(1, sizeof(daqr_cbor_t));
        DAQR_ENSURE_GOTO(dst->extra != NULL, DAQR_ERROR_OOM, fail);
        DAQR_CHECK_GOTO(daqr_cbor_clone(src->extra, dst->extra), fail);
    }
    if (src->fork_count > 0) {
        dst->forks = (daqr_fork_t *)daqr_calloc(src->fork_count, sizeof(daqr_fork_t));
        DAQR_ENSURE_GOTO(dst->forks != NULL, DAQR_ERROR_OOM, fail);
        dst->fork_cap = src->fork_count;
        for (size_t i = 0; i < src->fork_count; i++) {
            DAQR_CHECK_GOTO(daqr_cbor_clone(&src->forks[i].name, &dst->forks[i].name), fail);
            dst->forks[i].lost = src->forks[i].lost;
            if (src->forks[i].content.len > 0) {
                dst->forks[i].content.data = (uint8_t *)daqr_malloc(src->forks[i].content.len);
                DAQR_ENSURE_GOTO(dst->forks[i].content.data != NULL, DAQR_ERROR_OOM, fail);
                memcpy(dst->forks[i].content.data, src->forks[i].content.data, src->forks[i].content.len);
                dst->forks[i].content.len = src->forks[i].content.len;
            }
            dst->fork_count = i + 1;
        }
    }
    switch (src->kind) {
        case DAQR_NODE_DIR:
            if (src->u.dir.count > 0) {
                dst->u.dir.children = (daqr_child_t *)daqr_calloc(src->u.dir.count, sizeof(daqr_child_t));
                DAQR_ENSURE_GOTO(dst->u.dir.children != NULL, DAQR_ERROR_OOM, fail);
                dst->u.dir.cap = src->u.dir.count;
                for (size_t i = 0; i < src->u.dir.count; i++) {
                    DAQR_CHECK_GOTO(daqr_text_clone(&src->u.dir.children[i].name, &dst->u.dir.children[i].name), fail);
                    DAQR_CHECK_GOTO(daqr_node_clone(src->u.dir.children[i].node, &dst->u.dir.children[i].node), fail);
                    dst->u.dir.count = i + 1;
                }
            }
            break;
        case DAQR_NODE_FILE:
            dst->u.file = src->u.file;
            dst->u.file.content.data = NULL;
            if (src->u.file.content.len > 0) {
                dst->u.file.content.data = (uint8_t *)daqr_malloc(src->u.file.content.len);
                DAQR_ENSURE_GOTO(dst->u.file.content.data != NULL, DAQR_ERROR_OOM, fail);
                memcpy(dst->u.file.content.data, src->u.file.content.data, src->u.file.content.len);
            }
            break;
        case DAQR_NODE_LINK:
            DAQR_CHECK_GOTO(daqr_text_clone(&src->u.link.target, &dst->u.link.target), fail);
            break;
        case DAQR_NODE_CHARDEV:
        case DAQR_NODE_BLOCKDEV:
            dst->u.dev = src->u.dev;
            break;
        case DAQR_NODE_UNKNOWN:
            dst->u.unk.kind_id = src->u.unk.kind_id;
            if (src->u.unk.data.len > 0) {
                dst->u.unk.data.data = (uint8_t *)daqr_malloc(src->u.unk.data.len);
                DAQR_ENSURE_GOTO(dst->u.unk.data.data != NULL, DAQR_ERROR_OOM, fail);
                memcpy(dst->u.unk.data.data, src->u.unk.data.data, src->u.unk.data.len);
                dst->u.unk.data.len = src->u.unk.data.len;
            }
            break;
        default:
            break;
    }
    *out = dst;
    return DAQR_OK;
fail:
    daqr_node_free(dst);
    return err;
}

static ptrdiff_t daqr_dir_find_child(const daqr_node_t *dir, const daqr_text_t *name) {
    for (size_t i = 0; i < dir->u.dir.count; i++) {
        if (daqr_text_equal(&dir->u.dir.children[i].name, name)) return (ptrdiff_t)i;
    }
    return -1;
}

static daqr_error_t daqr_dir_add_child(daqr_node_t *dir, daqr_text_t name, daqr_node_t *child) {
    if (dir->u.dir.count == dir->u.dir.cap) {
        size_t nc = dir->u.dir.cap ? dir->u.dir.cap * 2 : 8;
        daqr_child_t *arr = (daqr_child_t *)daqr_realloc_array(dir->u.dir.children, nc, sizeof(daqr_child_t));
        if (!arr) return DAQR_ERROR_OOM;
        dir->u.dir.children = arr;
        dir->u.dir.cap = nc;
    }
    dir->u.dir.children[dir->u.dir.count].name = name;
    dir->u.dir.children[dir->u.dir.count].node = child;
    dir->u.dir.count++;
    return DAQR_OK;
}

// S73..S76: Merge directory node `later` into `earlier` (consumes `later`)
static daqr_error_t daqr_merge_dirs(daqr_node_t *earlier, daqr_node_t *later) {
    for (size_t i = 0; i < later->u.dir.count; i++) {
        daqr_text_t name = later->u.dir.children[i].name;
        daqr_node_t *node = later->u.dir.children[i].node;
        later->u.dir.children[i].name = (daqr_text_t){0};
        later->u.dir.children[i].node = NULL;

        ptrdiff_t idx = daqr_dir_find_child(earlier, &name);
        if (node->kind == DAQR_NODE_TOMBSTONE) { // S73
            daqr_text_free(&name);
            daqr_node_free(node);
            if (idx >= 0) {
                daqr_text_free(&earlier->u.dir.children[idx].name);
                daqr_node_free(earlier->u.dir.children[idx].node);
                size_t rem = earlier->u.dir.count - (size_t)idx - 1;
                if (rem > 0) memmove(&earlier->u.dir.children[idx], &earlier->u.dir.children[idx + 1],
                                     rem * sizeof(daqr_child_t));
                earlier->u.dir.count--;
            }
        } else if (node->kind == DAQR_NODE_DIR) { // S74
            daqr_node_t *ex;
            if (idx >= 0 && earlier->u.dir.children[idx].node->kind == DAQR_NODE_DIR) {
                ex = earlier->u.dir.children[idx].node;
                daqr_text_free(&name);
            } else {
                ex = daqr_node_new(DAQR_NODE_DIR);
                if (!ex) { daqr_text_free(&name); daqr_node_free(node); return DAQR_ERROR_OOM; }
                if (idx >= 0) {
                    daqr_node_free(earlier->u.dir.children[idx].node);
                    earlier->u.dir.children[idx].node = ex;
                    daqr_text_free(&name);
                } else {
                    daqr_error_t e = daqr_dir_add_child(earlier, name, ex);
                    if (e != DAQR_OK) { daqr_text_free(&name); daqr_node_free(ex); daqr_node_free(node); return e; }
                }
            }
            daqr_error_t e = daqr_merge_dirs(ex, node);
            daqr_node_free(node);
            if (e != DAQR_OK) return e;
        } else { // S75
            if (idx >= 0) {
                daqr_node_free(earlier->u.dir.children[idx].node);
                earlier->u.dir.children[idx].node = node;
                daqr_text_free(&name);
            } else {
                daqr_error_t e = daqr_dir_add_child(earlier, name, node);
                if (e != DAQR_OK) { daqr_text_free(&name); daqr_node_free(node); return e; }
            }
        }
    }
    // S76: if later.extra is not null, replace earlier.extra and earlier.forks
    if (later->extra) {
        if (earlier->extra) { daqr_cbor_free(earlier->extra); free(earlier->extra); }
        earlier->extra = later->extra;
        later->extra = NULL;
        for (size_t i = 0; i < earlier->fork_count; i++) {
            daqr_cbor_free(&earlier->forks[i].name);
            free(earlier->forks[i].content.data);
        }
        free(earlier->forks);
        earlier->forks = later->forks;
        earlier->fork_count = later->fork_count;
        earlier->fork_cap = later->fork_cap;
        later->forks = NULL; later->fork_count = 0; later->fork_cap = 0;
    }
    return DAQR_OK;
}

// --- Block generic structure & classification ---
typedef struct {
    uint64_t start;        // Offset from archive_start (byte 6)
    uint64_t end;          // Offset after data (before padding)
    uint64_t next;         // Offset after padding (even)
    uint64_t type;
    const uint8_t *data;
    size_t size;
} daqr_raw_block_t;

static bool daqr_is_critical_type(uint64_t t) {
    // Leading hex digit (padded to at least 2 digits): 0..9 = critical, A..F = non-critical
    uint64_t v = t;
    if (v < 0x100u) return (v >> 4) <= 9u;
    while (v >= 0x10u) v >>= 4;
    return v <= 9u;
}

static bool daqr_read_raw_block(const uint8_t *buf, size_t len, size_t *pos, size_t origin, daqr_raw_block_t *out) {
    size_t start = *pos;
    daqr_reader_t r = { buf, len, start };
    uint64_t btype;
    if (!daqr_read_leb128(&r, &btype, true)) return false; // C3
    if (btype == UINT64_C(0x905BCB957D) || btype == UINT64_C(0x15504DCA579)) return false; // FOOTER/OVERLAY_FOOTER
    uint64_t bsize = 0;
    uint64_t ss = btype & 3u;
    if (ss == 0) { uint8_t v; if (!daqr_read_u8(&r, &v)) return false; bsize = v; }
    else if (ss == 1) { uint16_t v; if (!daqr_read_u16le(&r, &v)) return false; bsize = v; }
    else if (ss == 2) { uint32_t v; if (!daqr_read_u32le(&r, &v)) return false; bsize = v; }
    else { if (!daqr_read_u64le(&r, &bsize)) return false; }
    if (bsize > (uint64_t)(r.len - r.pos)) return false;
    const uint8_t *data = r.p + r.pos;
    size_t end = r.pos + (size_t)bsize;
    size_t next = end;
    if (((end - start) & 1u) == 1u) { // C2: padding byte
        if (next >= len) return false;
        next++;
    }
    out->start = start - origin;
    out->end = end - origin;
    out->next = next - origin;
    out->type = btype;
    out->data = data;
    out->size = (size_t)bsize;
    *pos = next;
    return true;
}

static bool daqr_is_spacer_type(uint64_t t)   { return t <= 0x03u; }
static bool daqr_is_szhint_type(uint64_t t)   { return t == 0x04u; }
static bool daqr_is_meta_type(uint64_t t)     { return (t >= 0x10u && t <= 0x12u) || (t >= 0x14u && t <= 0x16u); }
static bool daqr_is_leaf_data_type(uint64_t t){ return t >= 0x20u && t <= 0x37u; }
static bool daqr_is_nonleaf_data_type(uint64_t t) {
    return (t >= 0x40u && t <= 0x42u) || (t >= 0x44u && t <= 0x46u) || (t >= 0x48u && t <= 0x4Au);
}
static bool daqr_is_dict_type(uint64_t t)     { return t == 0x50u || t == 0x51u || t == 0x52u || (t >= 0x54u && t <= 0x56u); }
static bool daqr_is_import_type(uint64_t t)   { return (t >= 0x58u && t <= 0x5Au) || (t >= 0x5Cu && t <= 0x5Eu); }
static bool daqr_is_module_type(uint64_t t)   { return t == 0x60u || t == 0x61u || t == 0x62u; }
static bool daqr_is_resource_type(uint64_t t) { return t >= 0x64u && t <= 0x66u; }
static bool daqr_is_pointer_type(uint64_t t)  { return t == 0x68u; }
static bool daqr_is_formula_type(uint64_t t)  { return (t >= 0x70u && t <= 0x72u) || (t >= 0x74u && t <= 0x76u); }

static bool daqr_is_defined_critical_type(uint64_t t) {
    return daqr_is_spacer_type(t) || daqr_is_szhint_type(t) || daqr_is_meta_type(t) ||
           daqr_is_leaf_data_type(t) || daqr_is_nonleaf_data_type(t) || daqr_is_dict_type(t) ||
           daqr_is_import_type(t) || daqr_is_module_type(t) || daqr_is_resource_type(t) ||
           daqr_is_pointer_type(t) || daqr_is_formula_type(t);
}

// --- Shared external structure decoder (C13..C16, D13..D16) ---
static daqr_error_t daqr_decode_ext_struct(const uint8_t *data, size_t len,
                                           bool compressed, bool has_checksum,
                                           const daqr_dict_t *dict,
                                           uint64_t max_decoded_size,
                                           uint64_t max_window_bytes,
                                           uint8_t **out_buf, size_t *out_len) {
    size_t csum_sz = has_checksum ? 8 : 0;
    DAQR_ENSURE(len >= csum_sz, DAQR_ERROR_INVALID);
    size_t body_len = len - csum_sz;
    uint64_t expected_csum = has_checksum ? daqr_load_u64le(data + body_len) : 0;

    uint8_t *dec = NULL;
    size_t dec_len = 0;

    if (!compressed) {
        DAQR_ENSURE((uint64_t)body_len <= max_decoded_size, DAQR_ERROR_INVALID); // S79, D39
        dec = (uint8_t *)daqr_malloc(body_len);
        if (!dec) return DAQR_ERROR_OOM;
        if (body_len) memcpy(dec, data, body_len);
        dec_len = body_len;
    } else {
        daqr_reader_t r = { data, body_len, 0 };
        uint64_t delta, shrink = 0;
        DAQR_ENSURE(daqr_read_leb128(&r, &delta, false), DAQR_ERROR_INVALID);
        if (delta == 0) {
            DAQR_ENSURE(daqr_read_leb128(&r, &shrink, false), DAQR_ERROR_INVALID);
        }
        uint8_t wd;
        DAQR_ENSURE(daqr_read_u8(&r, &wd), DAQR_ERROR_INVALID);
        size_t csize = body_len - r.pos;
        uint64_t orig_sz;
        if (delta != 0) {
            DAQR_ENSURE(daqr_add_u64((uint64_t)csize, delta, &orig_sz), DAQR_ERROR_INVALID); // C13
        } else {
            DAQR_ENSURE(shrink <= (uint64_t)csize, DAQR_ERROR_INVALID); // C14, C15
            orig_sz = (uint64_t)csize - shrink;
        }
        DAQR_ENSURE(orig_sz <= max_decoded_size, DAQR_ERROR_INVALID); // S79, D39
        DAQR_CHECK(daqr_zstd_decompress(data + r.pos, csize, wd, orig_sz, dict, max_window_bytes, &dec));
        dec_len = (size_t)orig_sz;
    }

    if (has_checksum) {
        if (daqr_xxh64(dec, dec_len, 0) != expected_csum) { // C16, D16
            free(dec);
            return DAQR_ERROR_INVALID;
        }
    }
    *out_buf = dec;
    *out_len = dec_len;
    return DAQR_OK;
}

// --- Locate archive (C37..C46) ---
static bool daqr_magics_match(const uint8_t h[6], const uint8_t f[6]) {
    return (memcmp(h, DAQR_HEADER_MAGIC, 6) == 0 && memcmp(f, DAQR_FOOTER_MAGIC, 6) == 0) ||
           (memcmp(h, DAQR_OVERLAY_HEADER_MAGIC, 6) == 0 && memcmp(f, DAQR_OVERLAY_FOOTER_MAGIC, 6) == 0);
}

static bool daqr_has_pe_cert_table(const uint8_t *file, size_t len, size_t *out_c) {
    if (len < 64 || file[0] != 0x4D || file[1] != 0x5A) return false;
    uint32_t p = daqr_load_u32le(file + 60);
    if ((uint64_t)p + 26 > len) return false;
    if (memcmp(file + p, "PE\0\0", 4) != 0) return false;
    uint64_t o = (uint64_t)p + 24;
    uint16_t magic = daqr_load_u16le(file + o);
    uint64_t d, n_off;
    if (magic == 0x10Bu) { d = o + 96; n_off = o + 92; }
    else if (magic == 0x20Bu) { d = o + 112; n_off = o + 108; }
    else return false;
    if (d + 40 > len) return false;
    uint32_t n = daqr_load_u32le(file + n_off);
    if (n < 5) return false;
    uint32_t c = daqr_load_u32le(file + d + 32);
    uint32_t s = daqr_load_u32le(file + d + 36);
    if (s == 0 || (uint64_t)c + (uint64_t)s != (uint64_t)len) return false;
    *out_c = (size_t)c;
    return true;
}

// C46: trim a located archive
static size_t daqr_trim_located(const uint8_t *a, size_t alen) {
    if (alen < 16) return alen;
    uint16_t n = daqr_load_u16le(a + alen - 2);
    if ((size_t)n + 10 > alen) return alen;
    size_t f = alen - (size_t)n - 10;
    size_t fstart = f + 8;
    daqr_reader_t fr = { a, f + 8 + n, fstart };
    uint64_t sz_hint, meta_back;
    if (!daqr_read_leb128(&fr, &sz_hint, false) || !daqr_read_leb128(&fr, &meta_back, false)) return alen;
    if (meta_back == 0 || meta_back > fstart) return alen;

    // Walk metadata chain backward
    size_t *mpos = NULL;
    size_t mcnt = 0, mcap = 0;
    size_t cur = fstart - (size_t)meta_back;
    while (cur >= 6 && cur < f) {
        size_t p = cur;
        daqr_raw_block_t blk;
        if (!daqr_read_raw_block(a, alen, &p, 0, &blk) || !daqr_is_meta_type(blk.type)) break;
        if (mcnt == mcap) {
            size_t nc = mcap ? mcap * 2 : 8;
            size_t *nm = (size_t *)daqr_realloc_array(mpos, nc, sizeof(size_t));
            if (!nm) break;
            mpos = nm; mcap = nc;
        }
        mpos[mcnt++] = cur;
        // Decode just enough to read previous_metadata_offset
        bool comp = ((blk.type & 4u) != 0);
        uint8_t *dec = NULL; size_t dlen = 0;
        if (daqr_decode_ext_struct(blk.data, blk.size, comp, true, NULL, UINT64_C(1) << 27, UINT64_C(1) << 27, &dec, &dlen) != DAQR_OK)
            break;
        daqr_reader_t mr = { dec, dlen, 0 };
        uint64_t prev_off = 0;
        bool ok = daqr_read_leb128(&mr, &prev_off, false);
        free(dec);
        if (!ok || prev_off == 0 || prev_off > cur) break;
        cur -= (size_t)prev_off;
    }

    size_t result = alen;
    // Check in forward order (reverse of mpos)
    for (size_t idx = mcnt; idx > 0; idx--) {
        size_t p = mpos[idx - 1];
        daqr_raw_block_t blk;
        if (!daqr_read_raw_block(a, alen, &p, 0, &blk)) continue;
        size_t e = blk.next;
        // Skip spacer blocks
        while (e < f) {
            size_t sp = e;
            daqr_raw_block_t sb;
            if (!daqr_read_raw_block(a, alen, &sp, 0, &sb) || !daqr_is_spacer_type(sb.type)) break;
            e = sb.next;
        }
        if (e < f && f - e >= 10 && memcmp(a + e, a + f, 6) == 0) {
            uint16_t fn = daqr_load_u16le(a + e + 6);
            if (e + (size_t)fn + 10 <= f) {
                result = e + (size_t)fn + 10;
                break;
            }
        }
    }
    free(mpos);
    return result;
}

static bool daqr_locate_back(const uint8_t *file, size_t len, size_t *out_h) {
    if (len < 16) return false;
    uint16_t n = daqr_load_u16le(file + len - 2);
    if ((size_t)n + 10 > len) return false;
    size_t f = len - (size_t)n - 10;
    bool is_std = (memcmp(file + f, DAQR_FOOTER_MAGIC, 6) == 0);
    bool is_ovl = (memcmp(file + f, DAQR_OVERLAY_FOOTER_MAGIC, 6) == 0);
    if (!is_std && !is_ovl) return false;
    if (daqr_load_u16le(file + f + 6) != n) return false;
    daqr_reader_t r = { file, f + 8 + n, f + 8 };
    uint64_t s;
    if (!daqr_read_leb128(&r, &s, false)) return false;
    if (s + 6 > (uint64_t)f) return false;
    size_t h = f - (size_t)s - 6;
    if (!daqr_magics_match(file + h, file + f)) return false;
    *out_h = h;
    return true;
}

daqr_error_t daqr_locate_archive(const uint8_t *file, size_t file_len,
                                 size_t *out_offset, size_t *out_len) {
    DAQR_ENSURE(file != NULL && out_offset != NULL && out_len != NULL, DAQR_ERROR_MISUSE);
    // Step 1 (C37): encrypted header at offset 0
    if (file_len >= 8 && (memcmp(file, DAQR_ENC_HEADER_MAGIC, 8) == 0 ||
                          memcmp(file, DAQR_ENC_MIRROR_HDR_MAGIC, 8) == 0)) {
        *out_offset = 0; *out_len = file_len;
        return DAQR_OK;
    }
    // Step 2 (C38)
    size_t back = 0;
    bool has_back = daqr_locate_back(file, file_len, &back);
    // Step 3: header magic at offset 0
    if (file_len >= 6 && (memcmp(file, DAQR_HEADER_MAGIC, 6) == 0 ||
                          memcmp(file, DAQR_OVERLAY_HEADER_MAGIC, 6) == 0)) {
        if (has_back && back == 0) { // C39
            *out_offset = 0;
            *out_len = daqr_trim_located(file, file_len);
            return DAQR_OK;
        }
        // C40, C41: scan forward from offset 6
        size_t pos = 6;
        while (pos < file_len) {
            if (file_len - pos >= 6 && (memcmp(file + pos, DAQR_FOOTER_MAGIC, 6) == 0 ||
                                        memcmp(file + pos, DAQR_OVERLAY_FOOTER_MAGIC, 6) == 0)) {
                DAQR_ENSURE(daqr_magics_match(file, file + pos), DAQR_ERROR_INVALID);
                DAQR_ENSURE(file_len - pos >= 10, DAQR_ERROR_INVALID);
                uint16_t m = daqr_load_u16le(file + pos + 6);
                DAQR_ENSURE(file_len - pos >= (size_t)m + 10, DAQR_ERROR_INVALID);
                *out_offset = 0;
                *out_len = pos + (size_t)m + 10;
                return DAQR_OK;
            }
            daqr_raw_block_t blk;
            if (!daqr_read_raw_block(file, file_len, &pos, 0, &blk)) return DAQR_ERROR_INVALID;
        }
        return DAQR_ERROR_INVALID;
    }
    // Step 4 (C42)
    if (has_back) {
        *out_offset = back;
        *out_len = daqr_trim_located(file + back, file_len - back);
        return DAQR_OK;
    }
    // Step 5 (C43, C44): PE certificate table
    size_t pe_c = 0;
    if (daqr_has_pe_cert_table(file, file_len, &pe_c)) {
        size_t z = 0;
        while (z < 7 && z < pe_c && file[pe_c - 1 - z] == 0) z++;
        for (size_t k = 0; k <= z; k++) {
            size_t sub_len = pe_c - k;
            size_t bh = 0;
            if (daqr_locate_back(file, sub_len, &bh)) {
                *out_offset = bh;
                *out_len = daqr_trim_located(file + bh, sub_len - bh);
                return DAQR_OK;
            }
        }
    }
    return DAQR_ERROR_INVALID; // C45
}

// --- Shorthand Registry Loader (S20..S24, S78) ---
typedef struct {
    uint8_t hash[32];
    uint8_t *data;
    size_t len;
    bool has_entropy_tables; // Only for dictionaries
} daqr_reg_entry_t;

typedef struct {
    daqr_reg_entry_t *entries;
    size_t count, cap;
} daqr_registry_t;

static void daqr_free_registry(daqr_registry_t *reg) {
    for (size_t i = 0; i < reg->count; i++) free(reg->entries[i].data);
    free(reg->entries);
    *reg = (daqr_registry_t){0};
}

static daqr_error_t daqr_reg_add(daqr_registry_t *reg, const uint8_t *data, size_t len, bool has_et) {
    if (reg->count == reg->cap) {
        size_t nc = reg->cap ? reg->cap * 2 : 16;
        daqr_reg_entry_t *ne = (daqr_reg_entry_t *)daqr_realloc_array(reg->entries, nc, sizeof(daqr_reg_entry_t));
        if (!ne) return DAQR_ERROR_OOM;
        reg->entries = ne; reg->cap = nc;
    }
    uint8_t *copy = (uint8_t *)daqr_malloc(len);
    if (!copy) return DAQR_ERROR_OOM;
    if (len) memcpy(copy, data, len);
    daqr_reg_entry_t *e = &reg->entries[reg->count++];
    daqr_sha512_256(copy, len, e->hash);
    e->data = copy;
    e->len = len;
    e->has_entropy_tables = has_et;
    return DAQR_OK;
}

static const daqr_reg_entry_t *daqr_reg_find(const daqr_registry_t *reg, const uint8_t hash[32]) {
    for (size_t i = 0; i < reg->count; i++) {
        if (memcmp(reg->entries[i].hash, hash, 32) == 0) return &reg->entries[i];
    }
    return NULL;
}

#ifdef _WIN32
// WTF-8 -> UTF-16LE (preserves lone surrogates, X2)
static wchar_t *daqr_wtf8_to_utf16(const uint8_t *s, size_t len, size_t *out_wlen) {
    wchar_t *w = (wchar_t *)daqr_calloc(len + 1, sizeof(wchar_t));
    if (!w) return NULL;
    size_t j = 0;
    for (size_t i = 0; i < len; ) {
        uint8_t b0 = s[i];
        uint32_t cp = 0;
        if (b0 < 0x80) { cp = b0; i += 1; }
        else if (b0 < 0xE0 && i + 1 < len) { cp = ((uint32_t)(b0 & 0x1F) << 6) | (s[i+1] & 0x3F); i += 2; }
        else if (b0 < 0xF0 && i + 2 < len) { cp = ((uint32_t)(b0 & 0x0F) << 12) | ((uint32_t)(s[i+1] & 0x3F) << 6) | (s[i+2] & 0x3F); i += 3; }
        else if (i + 3 < len) { cp = ((uint32_t)(b0 & 0x07) << 18) | ((uint32_t)(s[i+1] & 0x3F) << 12) | ((uint32_t)(s[i+2] & 0x3F) << 6) | (s[i+3] & 0x3F); i += 4; }
        else { cp = 0xFFFDu; i += 1; }
        if (cp <= 0xFFFF) { w[j++] = (wchar_t)cp; }
        else { cp -= 0x10000; w[j++] = (wchar_t)(0xD800 + (cp >> 10)); w[j++] = (wchar_t)(0xDC00 + (cp & 0x3FF)); }
    }
    w[j] = 0;
    if (out_wlen) *out_wlen = j;
    return w;
}

// UTF-16 (NUL-terminated) -> WTF-8: a pair of surrogates as the code point it makes, a lone
// surrogate as its own three bytes (X2, the reverse of daqr_wtf8_to_utf16); NULL only out of memory
static char *daqr_utf16_to_wtf8(const wchar_t *w) {
    if (!w) return NULL;
    size_t n = wcslen(w);
    char *s = (char *)daqr_malloc(n * 3 + 1); // (at most 3 bytes a unit, 4 a pair)
    if (!s) return NULL;
    size_t j = 0;
    for (size_t i = 0; i < n; i++) {
        uint32_t cp = (uint16_t)w[i];
        if (cp >= 0xD800 && cp < 0xDC00 && i + 1 < n && (uint16_t)w[i + 1] >= 0xDC00 && (uint16_t)w[i + 1] < 0xE000) {
            cp = 0x10000 + ((cp - 0xD800) << 10) + ((uint16_t)w[i + 1] - 0xDC00);
            i++;
        }
        if (cp < 0x80) s[j++] = (char)cp;
        else if (cp < 0x800) { s[j++] = (char)(0xC0 | (cp >> 6)); s[j++] = (char)(0x80 | (cp & 0x3F)); }
        else if (cp < 0x10000) {
            s[j++] = (char)(0xE0 | (cp >> 12));
            s[j++] = (char)(0x80 | ((cp >> 6) & 0x3F));
            s[j++] = (char)(0x80 | (cp & 0x3F));
        } else {
            s[j++] = (char)(0xF0 | (cp >> 18));
            s[j++] = (char)(0x80 | ((cp >> 12) & 0x3F));
            s[j++] = (char)(0x80 | ((cp >> 6) & 0x3F));
            s[j++] = (char)(0x80 | (cp & 0x3F));
        }
    }
    s[j] = 0;
    return s;
}

static FILE *daqr_fopen_utf8(const char *path, const char *mode) {
    wchar_t *wp = daqr_wtf8_to_utf16((const uint8_t *)path, strlen(path), NULL);
    wchar_t *wm = daqr_wtf8_to_utf16((const uint8_t *)mode, strlen(mode), NULL);
    FILE *f = (wp && wm) ? _wfopen(wp, wm) : NULL;
    free(wp); free(wm);
    return f;
}
#else
static FILE *daqr_fopen_utf8(const char *path, const char *mode) {
    return fopen(path, mode);
}
#endif

static uint8_t *daqr_slurp_file_c(const char *path, size_t *out_len) {
    FILE *f = daqr_fopen_utf8(path, "rb");
    if (!f) return NULL;
#ifdef _WIN32
    if (_fseeki64(f, 0, SEEK_END) != 0) { fclose(f); return NULL; }
    __int64 sz64 = _ftelli64(f);
    if (sz64 < 0 || (uint64_t)sz64 > (uint64_t)SIZE_MAX) { fclose(f); return NULL; }
    size_t sz = (size_t)sz64;
#else
    if (fseek(f, 0, SEEK_END) != 0) { fclose(f); return NULL; }
    long szl = ftell(f);
    if (szl < 0) { fclose(f); return NULL; }
    size_t sz = (size_t)szl;
#endif
    rewind(f);
    uint8_t *buf = (uint8_t *)daqr_malloc(sz);
    if (!buf) { fclose(f); return NULL; }
    if (sz > 0 && fread(buf, 1, sz, f) != sz) { free(buf); fclose(f); return NULL; }
    fclose(f);
    *out_len = sz;
    return buf;
}

static void daqr_load_registry_dir(const char *dir_path, bool is_dict, daqr_registry_t *reg) {
    if (!dir_path || !dir_path[0]) return;
#ifdef _WIN32
    size_t dlen = strlen(dir_path);
    char *pat = (char *)daqr_malloc(dlen + 3);
    if (!pat) return;
    memcpy(pat, dir_path, dlen);
    pat[dlen] = '\\'; pat[dlen + 1] = '*'; pat[dlen + 2] = 0;
    wchar_t *wpat = daqr_wtf8_to_utf16((const uint8_t *)pat, dlen + 2, NULL);
    free(pat);
    if (!wpat) return;
    WIN32_FIND_DATAW fd;
    HANDLE h = FindFirstFileW(wpat, &fd);
    free(wpat);
    if (h == INVALID_HANDLE_VALUE) return;
    do {
        if (fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) continue;
        char *cname = daqr_utf16_to_wtf8(fd.cFileName);
        if (!cname) continue;
        size_t nlen = strlen(cname);
        char *full = (char *)daqr_malloc(dlen + 1 + nlen + 1);
        if (full) {
            memcpy(full, dir_path, dlen);
            full[dlen] = '\\';
            memcpy(full + dlen + 1, cname, nlen + 1);
            size_t flen = 0;
            uint8_t *fdata = daqr_slurp_file_c(full, &flen);
            if (fdata) {
                daqr_reg_add(reg, fdata, flen, false);
                if (is_dict && flen >= 8 && daqr_load_u32le(fdata) == 0xEC30A437u) {
                    daqr_reg_add(reg, fdata + 8, flen - 8, true);
                }
                free(fdata);
            }
            free(full);
        }
        free(cname);
    } while (FindNextFileW(h, &fd));
    FindClose(h);
#else
    DIR *d = opendir(dir_path);
    if (!d) return;
    struct dirent *ent;
    while ((ent = readdir(d)) != NULL) {
        if (ent->d_name[0] == '.' && (ent->d_name[1] == 0 || (ent->d_name[1] == '.' && ent->d_name[2] == 0)))
            continue;
        size_t plen = strlen(dir_path) + 1 + strlen(ent->d_name) + 1;
        char *full = (char *)daqr_malloc(plen);
        if (!full) continue;
        snprintf(full, plen, "%s/%s", dir_path, ent->d_name);
        struct stat st;
        if (stat(full, &st) == 0 && S_ISREG(st.st_mode)) {
            size_t flen = 0;
            uint8_t *fdata = daqr_slurp_file_c(full, &flen);
            if (fdata) {
                daqr_reg_add(reg, fdata, flen, false);
                if (is_dict && flen >= 8 && daqr_load_u32le(fdata) == 0xEC30A437u) {
                    daqr_reg_add(reg, fdata + 8, flen - 8, true);
                }
                free(fdata);
            }
        }
        free(full);
    }
    closedir(d);
#endif
}

// --- Segment & Formula Runtime Structures ---
typedef struct {
    bool is_import;
    bool is_pointer;
    size_t block_idx;      // Index into segment's blocks
    // For non-leaf data block:
    bool decoded;
    daqr_bytes_t content;
    // For import item:
    bool ext_import;
    uint8_t *imp_path;
    size_t imp_path_len;
    uint64_t imp_offset;
    uint64_t imp_size;
    uint8_t imp_checksum[32];
    // For data pointer block:
    uint64_t ptr_seg;
    uint64_t ptr_ord;
    uint64_t ptr_size;
    uint64_t ptr_checksum;
    bool referenced;       // S17: must be referenced by at least one formula block
} daqr_nonleaf_item_t;

typedef struct {
    size_t block_idx;
    bool is_shorthand;
    bool has_entropy_tables;
    bool loaded;
    daqr_dict_t dict;
} daqr_seg_dict_t;

typedef struct {
    size_t block_idx;
    bool is_shorthand;
    bool loaded_wasm;      // Loaded into wah_module_t (only when applied, M153)
    daqr_wasm_mod_t wmod;
} daqr_seg_mod_t;

typedef struct {
    size_t block_idx;
    bool loaded;
    daqr_bytes_t data;
} daqr_seg_res_t;

typedef struct {
    size_t block_idx;      // Index into archive's blocks array
    bool is_formula;
    bool has_dict;
    uint64_t dict_idx;
    uint64_t num_outputs;
    bool evaluated;
    bool eval_failed;
    daqr_bytes_t *outputs; // Array[num_outputs]
} daqr_seg_leaf_t;

typedef struct {
    size_t first_block;    // First block index in archive->blocks
    size_t end_block;      // Index of metadata block (or total blocks if no metadata)
    bool has_meta;
    size_t meta_block_idx;

    daqr_seg_dict_t *dicts;   size_t dict_count;
    daqr_seg_mod_t  *mods;    size_t mod_count;
    daqr_seg_res_t  *ress;    size_t res_count;
    daqr_nonleaf_item_t *nl;  size_t nl_count;
    daqr_seg_leaf_t *leaves;  size_t leaf_count;
} daqr_segment_t;

typedef struct {
    const uint8_t *input;
    size_t input_len;
    bool is_overlay;
    bool salvage;
    daqr_raw_block_t *blocks;
    size_t block_count;
    daqr_segment_t *segs;
    size_t seg_count;

    const daqr_archive_t *base; // Archive base (after step 5)
    daqr_node_t *cur_root;      // Preceding result for internal imports
    // Paths given by the segments merged so far (S56): a DIR node where some segment had a
    // directory, a TOMBSTONE marker (no children) where one had anything else; NULL before the
    // first segment, so that no path, not even the root, is given then.
    daqr_node_t *given;
    daqr_registry_t dict_reg;
    daqr_registry_t mod_reg;

    // Effective limits
    uint64_t max_window_bytes;
    uint64_t max_module_mem_bytes;
    uint64_t max_module_bytes;
    uint64_t max_entries_per_seg;
    uint64_t max_depth;
    uint64_t max_path_bytes;
    uint64_t max_cbor_depth;
    uint64_t wasm_deadline_us;
} daqr_interp_ctx_t;

static daqr_error_t daqr_seg_get_dict(daqr_interp_ctx_t *ic, daqr_segment_t *seg, uint64_t idx, const daqr_dict_t **out) {
    DAQR_ENSURE(idx < seg->dict_count, DAQR_ERROR_INVALID);
    daqr_seg_dict_t *sd = &seg->dicts[idx];
    if (!sd->loaded) {
        const daqr_raw_block_t *blk = &ic->blocks[sd->block_idx];
        uint8_t *raw = NULL; size_t rlen = 0;
        bool has_et = false;
        if (sd->is_shorthand) {
            const daqr_reg_entry_t *re = daqr_reg_find(&ic->dict_reg, blk->data);
            DAQR_ENSURE(re != NULL, DAQR_ERROR_UNSUPPORTED); // S22
            raw = (uint8_t *)daqr_malloc(re->len);
            if (!raw) return DAQR_ERROR_OOM;
            if (re->len) memcpy(raw, re->data, re->len);
            rlen = re->len;
            has_et = re->has_entropy_tables;
        } else {
            has_et = ((blk->type & 4u) != 0); // D6
            DAQR_CHECK(daqr_decode_ext_struct(blk->data, blk->size, true, true, NULL,
                                              UINT64_C(1) << 27, ic->max_window_bytes, &raw, &rlen));
        }
        daqr_error_t e = daqr_init_dict(&sd->dict, raw, rlen, has_et);
        if (e != DAQR_OK) { free(raw); return e; }
        sd->loaded = true;
    }
    *out = &sd->dict;
    return DAQR_OK;
}

static daqr_error_t daqr_seg_get_resource(daqr_interp_ctx_t *ic, daqr_segment_t *seg, uint64_t idx, daqr_bytes_t *out) {
    DAQR_ENSURE(idx < seg->res_count, DAQR_ERROR_INVALID);
    daqr_seg_res_t *sr = &seg->ress[idx];
    if (!sr->loaded) {
        const daqr_raw_block_t *blk = &ic->blocks[sr->block_idx];
        DAQR_CHECK(daqr_decode_ext_struct(blk->data, blk->size, true, true, NULL,
                                          UINT64_C(1) << 27, ic->max_window_bytes,
                                          &sr->data.data, &sr->data.len));
        sr->loaded = true;
    }
    *out = sr->data;
    return DAQR_OK;
}

static daqr_error_t daqr_seg_get_module(daqr_interp_ctx_t *ic, daqr_segment_t *seg, uint64_t idx, const daqr_wasm_mod_t **out) {
    DAQR_ENSURE(idx < seg->mod_count, DAQR_ERROR_INVALID);
    daqr_seg_mod_t *sm = &seg->mods[idx];
    if (!sm->loaded_wasm) {
        const daqr_raw_block_t *blk = &ic->blocks[sm->block_idx];
        uint8_t *wasm = NULL; size_t wlen = 0;
        if (sm->is_shorthand) {
            const daqr_reg_entry_t *re = daqr_reg_find(&ic->mod_reg, blk->data);
            DAQR_ENSURE(re != NULL, DAQR_ERROR_UNSUPPORTED); // S22
            wasm = (uint8_t *)daqr_malloc(re->len);
            if (!wasm) return DAQR_ERROR_OOM;
            if (re->len) memcpy(wasm, re->data, re->len);
            wlen = re->len;
        } else {
            uint8_t *dec = NULL; size_t dlen = 0;
            DAQR_CHECK(daqr_decode_ext_struct(blk->data, blk->size, true, true, NULL,
                                              UINT64_C(1) << 27, ic->max_window_bytes, &dec, &dlen));
            if (dlen == 0) { free(dec); return DAQR_ERROR_INVALID; } // M4
            if (dec[0] == 0x00u) { // M2: stored form
                wasm = dec; wlen = dlen;
            } else if (dec[0] == 0x0Du) { // M3: split form
                daqr_error_t je = daqr_join_split_module(dec, dlen, &wasm, &wlen);
                free(dec);
                if (je != DAQR_OK) return je;
            } else {
                free(dec); return DAQR_ERROR_INVALID; // M4
            }
        }
        daqr_error_t le = daqr_load_wasm_mod(wasm, wlen, ic->max_module_bytes, &sm->wmod);
        free(wasm);
        if (le != DAQR_OK) return le;
        sm->loaded_wasm = true;
    }
    *out = &sm->wmod;
    return DAQR_OK;
}

// Record the paths that segment result `seg` gives into the trie `given` (S56): a node at a path,
// or a node other than a directory at one of its ancestors.
static daqr_error_t daqr_given_record(daqr_node_t *given, const daqr_node_t *seg) {
    for (size_t i = 0; i < seg->u.dir.count; i++) {
        const daqr_text_t *name = &seg->u.dir.children[i].name;
        const daqr_node_t *node = seg->u.dir.children[i].node;
        ptrdiff_t idx = daqr_dir_find_child(given, name);
        daqr_node_t *g = idx >= 0 ? given->u.dir.children[idx].node : NULL;
        if (g && g->kind != DAQR_NODE_DIR) continue; // everything under it given already
        if (node->kind != DAQR_NODE_DIR) {
            daqr_node_t *mark = daqr_node_new(DAQR_NODE_TOMBSTONE);
            if (!mark) return DAQR_ERROR_OOM;
            if (g) {
                daqr_node_free(g);
                given->u.dir.children[idx].node = mark;
            } else {
                daqr_text_t copy;
                daqr_error_t e = daqr_text_clone(name, &copy);
                if (e == DAQR_OK) e = daqr_dir_add_child(given, copy, mark);
                if (e != DAQR_OK) { daqr_node_free(mark); return e; }
            }
            continue;
        }
        if (!g) {
            g = daqr_node_new(DAQR_NODE_DIR);
            if (!g) return DAQR_ERROR_OOM;
            daqr_text_t copy;
            daqr_error_t e = daqr_text_clone(name, &copy);
            if (e == DAQR_OK) e = daqr_dir_add_child(given, copy, g);
            if (e != DAQR_OK) { daqr_node_free(g); return e; }
        }
        DAQR_CHECK(daqr_given_record(g, node));
    }
    return DAQR_OK;
}

// Whether the import path of `it` is given by a segment before the one being interpreted (S56).
static daqr_error_t daqr_import_given(const daqr_interp_ctx_t *ic, const daqr_nonleaf_item_t *it, bool *given) {
    const daqr_node_t *g = ic->given;
    *given = false;
    if (!g) return DAQR_OK;
    if (it->imp_path_len > 0) {
        size_t pos = 0;
        while (pos <= it->imp_path_len) {
            size_t slash = pos;
            while (slash < it->imp_path_len && it->imp_path[slash] != '/') slash++;
            daqr_text_t comp;
            DAQR_CHECK(daqr_decode_text_field(it->imp_path + pos, slash - pos, true, &comp)); // O9
            ptrdiff_t ci = daqr_dir_find_child(g, &comp);
            daqr_text_free(&comp);
            if (ci < 0) return DAQR_OK; // nothing at this prefix, nor under it
            g = g->u.dir.children[ci].node;
            if (g->kind != DAQR_NODE_DIR) { *given = true; return DAQR_OK; }
            if (slash == it->imp_path_len) break;
            pos = slash + 1;
        }
    }
    *given = true;
    return DAQR_OK;
}

// Resolve an import (O9..O14, O26..O29)
static daqr_error_t daqr_resolve_import(daqr_interp_ctx_t *ic, const daqr_nonleaf_item_t *it, daqr_bytes_t *out) {
    bool given;
    DAQR_CHECK(daqr_import_given(ic, it, &given));
    // O26, O27: an internal import of a path a preceding segment gave, an external one of a path none gave
    DAQR_ENSURE(given != it->ext_import, DAQR_ERROR_INVALID);
    // O28, O29: only an external import (of a path no segment gave) depends on the base
    daqr_error_t lookup_err = it->ext_import ? DAQR_ERROR_BASE : DAQR_ERROR_INVALID;
    const daqr_node_t *node = it->ext_import ? ic->base->root : ic->cur_root;

    if (it->imp_path_len > 0) {
        size_t pos = 0;
        while (pos <= it->imp_path_len) {
            size_t slash = pos;
            while (slash < it->imp_path_len && it->imp_path[slash] != '/') slash++;
            daqr_text_t comp;
            DAQR_CHECK(daqr_decode_text_field(it->imp_path + pos, slash - pos, true, &comp)); // O9 -> always invalid
            if (node->kind != DAQR_NODE_DIR) { daqr_text_free(&comp); return lookup_err; } // O10
            ptrdiff_t ci = daqr_dir_find_child(node, &comp);
            daqr_text_free(&comp);
            if (ci < 0) return lookup_err; // O11
            node = node->u.dir.children[ci].node;
            if (slash == it->imp_path_len) break;
            pos = slash + 1;
        }
    }
    if (node->kind != DAQR_NODE_FILE) return lookup_err; // O12
    uint64_t end;
    if (!daqr_add_u64(it->imp_offset, it->imp_size, &end) || end > (uint64_t)node->u.file.content.len)
        return lookup_err; // O13
    const uint8_t *slice = node->u.file.content.data + (size_t)it->imp_offset;
    uint8_t h[32];
    daqr_sha512_256(slice, (size_t)it->imp_size, h);
    if (memcmp(h, it->imp_checksum, 32) != 0) return lookup_err; // O14
    out->data = (uint8_t *)daqr_malloc((size_t)it->imp_size);
    if (!out->data) return DAQR_ERROR_OOM;
    if (it->imp_size) memcpy(out->data, slice, (size_t)it->imp_size);
    out->len = (size_t)it->imp_size;
    return DAQR_OK;
}

// Resolve a non-leaf item (D18, D27..D33, O9..O14, O26..O29)
static daqr_error_t daqr_seg_get_nonleaf(daqr_interp_ctx_t *ic, size_t seg_idx, size_t item_idx, daqr_bytes_t *out) {
    daqr_segment_t *seg = &ic->segs[seg_idx];
    DAQR_ENSURE(item_idx < seg->nl_count, DAQR_ERROR_INVALID);
    daqr_nonleaf_item_t *it = &seg->nl[item_idx];
    if (!it->decoded) {
        if (it->is_import) {
            DAQR_CHECK(daqr_resolve_import(ic, it, &it->content));
        } else if (it->is_pointer) { // D27..D33
            DAQR_ENSURE(it->ptr_seg < (uint64_t)seg_idx, DAQR_ERROR_INVALID); // D27, D34
            size_t tseg_idx = seg_idx - 1 - (size_t)it->ptr_seg;
            daqr_segment_t *tseg = &ic->segs[tseg_idx];
            DAQR_ENSURE(it->ptr_ord < (uint64_t)tseg->nl_count, DAQR_ERROR_INVALID); // D28
            daqr_nonleaf_item_t *tit = &tseg->nl[it->ptr_ord];
            DAQR_ENSURE(!tit->is_import && !tit->is_pointer, DAQR_ERROR_INVALID); // D29, D30
            daqr_bytes_t tcontent;
            DAQR_CHECK(daqr_seg_get_nonleaf(ic, tseg_idx, (size_t)it->ptr_ord, &tcontent)); // D31
            DAQR_ENSURE((uint64_t)tcontent.len == it->ptr_size, DAQR_ERROR_INVALID); // D38
            DAQR_ENSURE(daqr_xxh64(tcontent.data, tcontent.len, 0) == it->ptr_checksum, DAQR_ERROR_INVALID); // D32
            it->content.data = (uint8_t *)daqr_malloc(tcontent.len);
            if (!it->content.data) return DAQR_ERROR_OOM;
            if (tcontent.len) memcpy(it->content.data, tcontent.data, tcontent.len);
            it->content.len = tcontent.len;
        } else {
            // Non-leaf data block (40..4A)
            const daqr_raw_block_t *blk = &ic->blocks[it->block_idx];
            uint64_t kk = (blk->type >> 2) & 3u;
            bool comp = (kk != 0);
            bool has_dict = (kk == 2);
            daqr_reader_t r = { blk->data, blk->size, 0 };
            const daqr_dict_t *dict = NULL;
            if (has_dict) {
                uint64_t didx;
                DAQR_ENSURE(daqr_read_leb128(&r, &didx, false), DAQR_ERROR_INVALID);
                DAQR_ENSURE(didx < seg->dict_count && seg->dicts[didx].block_idx < it->block_idx, DAQR_ERROR_INVALID); // S15
                DAQR_CHECK(daqr_seg_get_dict(ic, seg, didx, &dict));
            }
            DAQR_CHECK(daqr_decode_ext_struct(blk->data + r.pos, blk->size - r.pos, comp, true, dict,
                                              UINT64_C(1) << 27, ic->max_window_bytes,
                                              &it->content.data, &it->content.len));
        }
        it->decoded = true;
    }
    *out = it->content;
    return DAQR_OK;
}

// --- Formula Block Evaluation (F1..F58) ---
static daqr_error_t daqr_eval_formula(daqr_interp_ctx_t *ic, size_t seg_idx, daqr_seg_leaf_t *leaf) {
    daqr_segment_t *seg = &ic->segs[seg_idx];
    const daqr_raw_block_t *blk = &ic->blocks[leaf->block_idx];
    daqr_reader_t r = { blk->data, blk->size, 0 };
    const daqr_dict_t *dict = NULL;
    if (leaf->has_dict) {
        uint64_t didx;
        DAQR_ENSURE(daqr_read_leb128(&r, &didx, false), DAQR_ERROR_INVALID);
        DAQR_ENSURE(didx < seg->dict_count && seg->dicts[didx].block_idx < leaf->block_idx, DAQR_ERROR_INVALID); // S15
        DAQR_CHECK(daqr_seg_get_dict(ic, seg, didx, &dict));
    }
    uint64_t num_outputs;
    DAQR_ENSURE(daqr_read_leb128(&r, &num_outputs, false) && num_outputs >= 1, DAQR_ERROR_INVALID); // F2
    leaf->num_outputs = num_outputs;

    uint8_t *fdata = NULL; size_t flen = 0;
    DAQR_CHECK(daqr_decode_ext_struct(blk->data + r.pos, blk->size - r.pos, true, true, dict,
                                      UINT64_C(1) << 27, ic->max_window_bytes, &fdata, &flen));

    daqr_error_t err = DAQR_OK;
    daqr_reader_t fr = { fdata, flen, 0 };
    uint64_t num_blocks = 0, num_res = 0, num_mod = 0;
    size_t *ref_nl = NULL;
    uint64_t *res_idx = NULL, *mod_idx = NULL;
    bool *used_nl = NULL, *used_res = NULL, *used_mod = NULL;
    daqr_bytes_t *stack = NULL;
    size_t sp = 0, scap = 0;
    uint64_t *nl_min_start = NULL, *nl_max_end = NULL;

    // Find ordinal of first non-leaf item following this formula block (F3)
    size_t first_nl_after = 0;
    while (first_nl_after < seg->nl_count && seg->nl[first_nl_after].block_idx <= leaf->block_idx)
        first_nl_after++;

    DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &num_blocks, false), DAQR_ERROR_INVALID, cleanup);
    DAQR_ENSURE_GOTO(num_blocks <= (uint64_t)(seg->nl_count - first_nl_after), DAQR_ERROR_INVALID, cleanup);
    if (num_blocks > 0) {
        ref_nl = (size_t *)daqr_calloc((size_t)num_blocks, sizeof(size_t));
        used_nl = (bool *)daqr_calloc((size_t)num_blocks, sizeof(bool));
        DAQR_ENSURE_GOTO(ref_nl && used_nl, DAQR_ERROR_OOM, cleanup);
        uint64_t ord = 0;
        for (uint64_t i = 0; i < num_blocks; i++) {
            uint64_t d;
            DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &d, false), DAQR_ERROR_INVALID, cleanup);
            if (i == 0) ord = d;
            else {
                DAQR_ENSURE_GOTO(daqr_add_u64(ord, d, &ord) && daqr_add_u64(ord, 1, &ord), DAQR_ERROR_INVALID, cleanup);
            }
            DAQR_ENSURE_GOTO(ord < (uint64_t)(seg->nl_count - first_nl_after), DAQR_ERROR_INVALID, cleanup); // F4
            ref_nl[i] = first_nl_after + (size_t)ord;
        }
    }

    DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &num_res, false), DAQR_ERROR_INVALID, cleanup);
    DAQR_ENSURE_GOTO(num_res <= (uint64_t)(fr.len - fr.pos), DAQR_ERROR_INVALID, cleanup);
    if (num_res > 0) {
        res_idx = (uint64_t *)daqr_calloc((size_t)num_res, sizeof(uint64_t));
        used_res = (bool *)daqr_calloc((size_t)num_res, sizeof(bool));
        DAQR_ENSURE_GOTO(res_idx && used_res, DAQR_ERROR_OOM, cleanup);
        for (uint64_t i = 0; i < num_res; i++) {
            DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &res_idx[i], false), DAQR_ERROR_INVALID, cleanup);
            DAQR_ENSURE_GOTO(res_idx[i] < seg->res_count && seg->ress[res_idx[i]].block_idx < leaf->block_idx,
                             DAQR_ERROR_INVALID, cleanup); // F6, F8, S16
        }
    }

    DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &num_mod, false), DAQR_ERROR_INVALID, cleanup);
    DAQR_ENSURE_GOTO(num_mod <= (uint64_t)(fr.len - fr.pos), DAQR_ERROR_INVALID, cleanup);
    if (num_mod > 0) {
        mod_idx = (uint64_t *)daqr_calloc((size_t)num_mod, sizeof(uint64_t));
        used_mod = (bool *)daqr_calloc((size_t)num_mod, sizeof(bool));
        DAQR_ENSURE_GOTO(mod_idx && used_mod, DAQR_ERROR_OOM, cleanup);
        for (uint64_t i = 0; i < num_mod; i++) {
            DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &mod_idx[i], false), DAQR_ERROR_INVALID, cleanup);
            DAQR_ENSURE_GOTO(mod_idx[i] < seg->mod_count && seg->mods[mod_idx[i]].block_idx < leaf->block_idx,
                             DAQR_ERROR_INVALID, cleanup); // F5, F7, S16
        }
    }

    // Track formula work & basis (F57)
    uint64_t formula_work = 0;
    uint64_t formula_basis = 0;
    if (num_blocks) {
        nl_min_start = (uint64_t *)daqr_calloc((size_t)num_blocks, sizeof(uint64_t));
        nl_max_end   = (uint64_t *)daqr_calloc((size_t)num_blocks, sizeof(uint64_t));
        DAQR_ENSURE_GOTO(nl_min_start && nl_max_end, DAQR_ERROR_OOM, cleanup);
    }
    // Execute instructions (F9..F51)
    while (fr.pos < fr.len) {
        uint8_t op;
        daqr_read_u8(&fr, &op);
        switch (op) {
            case 0x00: // Nop (F16)
                break;
            case 0x01: { // Literal (F17)
                uint64_t lsz;
                const uint8_t *ld;
                DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &lsz, false) && lsz <= (uint64_t)(fr.len - fr.pos),
                                 DAQR_ERROR_INVALID, cleanup);
                daqr_read_bytes(&fr, &ld, (size_t)lsz);
                uint8_t *copy = (uint8_t *)daqr_malloc((size_t)lsz);
                DAQR_ENSURE_GOTO(copy != NULL, DAQR_ERROR_OOM, cleanup);
                if (lsz) memcpy(copy, ld, (size_t)lsz);
                if (sp == scap) {
                    size_t nc = scap ? scap * 2 : 16;
                    daqr_bytes_t *ns = (daqr_bytes_t *)daqr_realloc_array(stack, nc, sizeof(daqr_bytes_t));
                    DAQR_ENSURE_GOTO(ns != NULL, DAQR_ERROR_OOM, cleanup);
                    stack = ns; scap = nc;
                }
                stack[sp].data = copy; stack[sp].len = (size_t)lsz; sp++;
                daqr_add_u64(formula_work, lsz, &formula_work);
                daqr_add_u64(formula_basis, lsz, &formula_basis);
                break;
            }
            case 0x02: { // ModuleBytes (F18..F21)
                uint64_t mi, msz;
                DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &mi, false) && daqr_read_leb128(&fr, &msz, false),
                                 DAQR_ERROR_INVALID, cleanup);
                DAQR_ENSURE_GOTO(mi < num_mod, DAQR_ERROR_INVALID, cleanup); // F18
                used_mod[mi] = true;
                daqr_seg_mod_t *sm = &seg->mods[mod_idx[mi]];
                DAQR_ENSURE_GOTO(!sm->is_shorthand, DAQR_ERROR_INVALID, cleanup); // F19
                const daqr_raw_block_t *mb = &ic->blocks[sm->block_idx];
                DAQR_ENSURE_GOTO((uint64_t)mb->size == msz, DAQR_ERROR_INVALID, cleanup); // F20
                uint8_t *copy = (uint8_t *)daqr_malloc(mb->size);
                DAQR_ENSURE_GOTO(copy != NULL, DAQR_ERROR_OOM, cleanup);
                if (mb->size) memcpy(copy, mb->data, mb->size);
                if (sp == scap) {
                    size_t nc = scap ? scap * 2 : 16;
                    daqr_bytes_t *ns = (daqr_bytes_t *)daqr_realloc_array(stack, nc, sizeof(daqr_bytes_t));
                    DAQR_ENSURE_GOTO(ns != NULL, DAQR_ERROR_OOM, cleanup);
                    stack = ns; scap = nc;
                }
                stack[sp].data = copy; stack[sp].len = mb->size; sp++;
                daqr_add_u64(formula_work, msz, &formula_work);
                daqr_add_u64(formula_basis, msz, &formula_basis);
                break;
            }
            case 0x03: { // ResourceBytes (F22..F24)
                uint64_t ri, rsz;
                DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &ri, false) && daqr_read_leb128(&fr, &rsz, false),
                                 DAQR_ERROR_INVALID, cleanup);
                DAQR_ENSURE_GOTO(ri < num_res, DAQR_ERROR_INVALID, cleanup); // F22
                used_res[ri] = true;
                { daqr_bytes_t _rc; DAQR_CHECK_GOTO(daqr_seg_get_resource(ic, seg, res_idx[ri], &_rc), cleanup); }
                const daqr_raw_block_t *rb = &ic->blocks[seg->ress[res_idx[ri]].block_idx];
                DAQR_ENSURE_GOTO((uint64_t)rb->size == rsz, DAQR_ERROR_INVALID, cleanup); // F23
                uint8_t *copy = (uint8_t *)daqr_malloc(rb->size);
                DAQR_ENSURE_GOTO(copy != NULL, DAQR_ERROR_OOM, cleanup);
                if (rb->size) memcpy(copy, rb->data, rb->size);
                if (sp == scap) {
                    size_t nc = scap ? scap * 2 : 16;
                    daqr_bytes_t *ns = (daqr_bytes_t *)daqr_realloc_array(stack, nc, sizeof(daqr_bytes_t));
                    DAQR_ENSURE_GOTO(ns != NULL, DAQR_ERROR_OOM, cleanup);
                    stack = ns; scap = nc;
                }
                stack[sp].data = copy; stack[sp].len = rb->size; sp++;
                daqr_add_u64(formula_work, rsz, &formula_work);
                daqr_add_u64(formula_basis, rsz, &formula_basis);
                break;
            }
            case 0x0E: { // Drop (F51)
                DAQR_ENSURE_GOTO(sp >= 1, DAQR_ERROR_INVALID, cleanup);
                free(stack[--sp].data);
                break;
            }
            case 0x0F: { // Swap (F25, F26)
                uint64_t depth;
                DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &depth, false), DAQR_ERROR_INVALID, cleanup);
                DAQR_ENSURE_GOTO(depth < (uint64_t)sp, DAQR_ERROR_INVALID, cleanup);
                daqr_bytes_t tmp = stack[sp - 1];
                stack[sp - 1] = stack[sp - 1 - (size_t)depth];
                stack[sp - 1 - (size_t)depth] = tmp;
                break;
            }
            case 0x10: { // Slice (F27..F29)
                uint64_t sb, st, slen;
                DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &sb, false) &&
                                 daqr_read_leb128(&fr, &st, false) &&
                                 daqr_read_leb128(&fr, &slen, false), DAQR_ERROR_INVALID, cleanup);
                DAQR_ENSURE_GOTO(sb < num_blocks, DAQR_ERROR_INVALID, cleanup); // F27
                used_nl[sb] = true;
                seg->nl[ref_nl[sb]].referenced = true;
                daqr_bytes_t content;
                DAQR_CHECK_GOTO(daqr_seg_get_nonleaf(ic, seg_idx, ref_nl[sb], &content), cleanup);
                uint64_t send;
                DAQR_ENSURE_GOTO(daqr_add_u64(st, slen, &send) && send <= (uint64_t)content.len,
                                 DAQR_ERROR_INVALID, cleanup); // F28
                uint8_t *copy = (uint8_t *)daqr_malloc((size_t)slen);
                DAQR_ENSURE_GOTO(copy != NULL, DAQR_ERROR_OOM, cleanup);
                if (slen) memcpy(copy, content.data + (size_t)st, (size_t)slen);
                if (sp == scap) {
                    size_t nc = scap ? scap * 2 : 16;
                    daqr_bytes_t *ns = (daqr_bytes_t *)daqr_realloc_array(stack, nc, sizeof(daqr_bytes_t));
                    DAQR_ENSURE_GOTO(ns != NULL, DAQR_ERROR_OOM, cleanup);
                    stack = ns; scap = nc;
                }
                stack[sp].data = copy; stack[sp].len = (size_t)slen; sp++;
                daqr_add_u64(formula_work, slen, &formula_work);
                if (nl_max_end[sb] == 0 && slen > 0) { nl_min_start[sb] = st; nl_max_end[sb] = send; }
                else if (slen > 0) {
                    if (st < nl_min_start[sb]) nl_min_start[sb] = st;
                    if (send > nl_max_end[sb]) nl_max_end[sb] = send;
                }
                break;
            }
            case 0x12: { // Concatenate (F35)
                uint64_t cnt;
                DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &cnt, false), DAQR_ERROR_INVALID, cleanup);
                DAQR_ENSURE_GOTO(cnt <= (uint64_t)sp, DAQR_ERROR_INVALID, cleanup);
                size_t base = sp - (size_t)cnt;
                size_t tot = 0;
                for (size_t i = 0; i < (size_t)cnt; i++) {
                    DAQR_ENSURE_GOTO(daqr_add_sz(tot, stack[base + i].len, &tot), DAQR_ERROR_RESOURCE, cleanup);
                }
                uint8_t *buf = (uint8_t *)daqr_malloc(tot);
                DAQR_ENSURE_GOTO(buf != NULL, DAQR_ERROR_OOM, cleanup);
                size_t off = 0;
                for (size_t i = 0; i < (size_t)cnt; i++) {
                    if (stack[base + i].len) memcpy(buf + off, stack[base + i].data, stack[base + i].len);
                    off += stack[base + i].len;
                    free(stack[base + i].data);
                }
                sp = base;
                if (sp == scap) {
                    size_t nc = scap ? scap * 2 : 16;
                    daqr_bytes_t *ns = (daqr_bytes_t *)daqr_realloc_array(stack, nc, sizeof(daqr_bytes_t));
                    DAQR_ENSURE_GOTO(ns != NULL, DAQR_ERROR_OOM, cleanup);
                    stack = ns; scap = nc;
                }
                stack[sp].data = buf; stack[sp].len = tot; sp++;
                daqr_add_u64(formula_work, (uint64_t)tot, &formula_work);
                break;
            }
            case 0x13: { // Pack (F36)
                uint64_t cnt;
                DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &cnt, false), DAQR_ERROR_INVALID, cleanup);
                DAQR_ENSURE_GOTO(cnt <= (uint64_t)sp, DAQR_ERROR_INVALID, cleanup);
                size_t base = sp - (size_t)cnt;
                size_t hdr_sz;
                DAQR_ENSURE_GOTO(daqr_mul_sz((size_t)cnt + 1, 8, &hdr_sz), DAQR_ERROR_RESOURCE, cleanup);
                size_t tot = hdr_sz;
                for (size_t i = 0; i < (size_t)cnt; i++) {
                    DAQR_ENSURE_GOTO(daqr_add_sz(tot, stack[base + i].len, &tot), DAQR_ERROR_RESOURCE, cleanup);
                }
                uint8_t *buf = (uint8_t *)daqr_malloc(tot);
                DAQR_ENSURE_GOTO(buf != NULL, DAQR_ERROR_OOM, cleanup);
                daqr_store_u64le(buf, cnt);
                uint64_t cum = 0;
                size_t off = hdr_sz;
                for (size_t i = 0; i < (size_t)cnt; i++) {
                    cum += (uint64_t)stack[base + i].len;
                    daqr_store_u64le(buf + 8 * (i + 1), cum);
                    if (stack[base + i].len) memcpy(buf + off, stack[base + i].data, stack[base + i].len);
                    off += stack[base + i].len;
                    free(stack[base + i].data);
                }
                sp = base;
                if (sp == scap) {
                    size_t nc = scap ? scap * 2 : 16;
                    daqr_bytes_t *ns = (daqr_bytes_t *)daqr_realloc_array(stack, nc, sizeof(daqr_bytes_t));
                    DAQR_ENSURE_GOTO(ns != NULL, DAQR_ERROR_OOM, cleanup);
                    stack = ns; scap = nc;
                }
                stack[sp].data = buf; stack[sp].len = tot; sp++;
                daqr_add_u64(formula_work, (uint64_t)tot, &formula_work);
                break;
            }
            case 0x14: { // Split (F37..F39)
                uint64_t cnt;
                DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &cnt, false) && cnt >= 1, DAQR_ERROR_INVALID, cleanup); // F37
                DAQR_ENSURE_GOTO(cnt <= (uint64_t)(fr.len - fr.pos), DAQR_ERROR_INVALID, cleanup);
                uint64_t *sizes = (uint64_t *)daqr_calloc((size_t)cnt, sizeof(uint64_t));
                DAQR_ENSURE_GOTO(sizes != NULL, DAQR_ERROR_OOM, cleanup);
                uint64_t sum = 0;
                for (uint64_t i = 0; i < cnt; i++) {
                    if (!daqr_read_leb128(&fr, &sizes[i], false) || !daqr_add_u64(sum, sizes[i], &sum)) {
                        free(sizes); err = DAQR_ERROR_INVALID; goto cleanup;
                    }
                }
                if (sp < 1 || sum != (uint64_t)stack[sp - 1].len) { // F38
                    free(sizes); err = DAQR_ERROR_INVALID; goto cleanup;
                }
                daqr_bytes_t x = stack[--sp];
                daqr_add_u64(formula_work, (uint64_t)x.len, &formula_work);
                size_t off = 0;
                for (uint64_t i = 0; i < cnt; i++) {
                    uint8_t *p = (uint8_t *)daqr_malloc((size_t)sizes[i]);
                    if (!p) { free(x.data); free(sizes); err = DAQR_ERROR_OOM; goto cleanup; }
                    if (sizes[i]) memcpy(p, x.data + off, (size_t)sizes[i]);
                    off += (size_t)sizes[i];
                    if (sp == scap) {
                        size_t nc = scap ? scap * 2 : 16;
                        daqr_bytes_t *ns = (daqr_bytes_t *)daqr_realloc_array(stack, nc, sizeof(daqr_bytes_t));
                        if (!ns) { free(p); free(x.data); free(sizes); err = DAQR_ERROR_OOM; goto cleanup; }
                        stack = ns; scap = nc;
                    }
                    stack[sp].data = p; stack[sp].len = (size_t)sizes[i]; sp++;
                }
                free(x.data);
                free(sizes);
                break;
            }
            case 0x15: { // Patch (F40..F46)
                uint64_t psz;
                DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &psz, false), DAQR_ERROR_INVALID, cleanup);
                DAQR_ENSURE_GOTO(sp >= 2, DAQR_ERROR_INVALID, cleanup);
                daqr_bytes_t patch = stack[--sp];
                daqr_bytes_t source = stack[--sp];
                daqr_add_u64(formula_work, (uint64_t)source.len, &formula_work);
                daqr_add_u64(formula_work, (uint64_t)patch.len, &formula_work);
                daqr_add_u64(formula_work, psz, &formula_work);
                uint8_t *pout = NULL;
                daqr_error_t pe = daqr_zstd_patch(source.data, source.len, patch.data, patch.len, psz, &pout);
                free(source.data); free(patch.data);
                DAQR_CHECK_GOTO(pe, cleanup);
                stack[sp].data = pout; stack[sp].len = (size_t)psz; sp++;
                break;
            }
            case 0x16: { // Apply (F30..F34)
                uint64_t amod, anres, apsz, amem, antl, anin, anout;
                DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &amod, false) && amod < num_mod, DAQR_ERROR_INVALID, cleanup); // F30
                used_mod[amod] = true;
                DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &anres, false) && anres <= (uint64_t)(fr.len - fr.pos),
                                 DAQR_ERROR_INVALID, cleanup);
                uint64_t *ares = anres ? (uint64_t *)daqr_calloc((size_t)anres, sizeof(uint64_t)) : NULL;
                if (anres && !ares) { err = DAQR_ERROR_OOM; goto cleanup; }
                for (uint64_t i = 0; i < anres; i++) {
                    if (!daqr_read_leb128(&fr, &ares[i], false) || ares[i] >= num_res) { // F31
                        free(ares); err = DAQR_ERROR_INVALID; goto cleanup;
                    }
                    used_res[ares[i]] = true;
                }
                const uint8_t *aparam = NULL;
                if (!daqr_read_leb128(&fr, &apsz, false) || apsz > (uint64_t)(fr.len - fr.pos)) {
                    free(ares); err = DAQR_ERROR_INVALID; goto cleanup;
                }
                daqr_read_bytes(&fr, &aparam, (size_t)apsz);
                if (!daqr_read_leb128(&fr, &amem, false) ||
                    !daqr_read_leb128(&fr, &antl, false) || antl > (uint64_t)(fr.len - fr.pos)) {
                    free(ares); err = DAQR_ERROR_INVALID; goto cleanup;
                }
                uint64_t *atl = antl ? (uint64_t *)daqr_calloc((size_t)antl, sizeof(uint64_t)) : NULL;
                if (antl && !atl) { free(ares); err = DAQR_ERROR_OOM; goto cleanup; }
                for (uint64_t i = 0; i < antl; i++) {
                    if (!daqr_read_leb128(&fr, &atl[i], false)) {
                        free(atl); free(ares); err = DAQR_ERROR_INVALID; goto cleanup;
                    }
                }
                if (!daqr_read_leb128(&fr, &anin, false) ||
                    !daqr_read_leb128(&fr, &anout, false) || anout < 1 || anout > (uint64_t)(fr.len - fr.pos)) { // F32
                    free(atl); free(ares); err = DAQR_ERROR_INVALID; goto cleanup;
                }
                uint64_t *aosz = (uint64_t *)daqr_calloc((size_t)anout, sizeof(uint64_t));
                if (!aosz) { free(atl); free(ares); err = DAQR_ERROR_OOM; goto cleanup; }
                for (uint64_t i = 0; i < anout; i++) {
                    if (!daqr_read_leb128(&fr, &aosz[i], false)) {
                        free(aosz); free(atl); free(ares); err = DAQR_ERROR_INVALID; goto cleanup;
                    }
                }
                if (anin > (uint64_t)sp) {
                    free(aosz); free(atl); free(ares); err = DAQR_ERROR_INVALID; goto cleanup;
                }
                // Load module & resources
                const daqr_wasm_mod_t *wmod = NULL;
                daqr_error_t me = daqr_seg_get_module(ic, seg, mod_idx[amod], &wmod);
                if (me != DAQR_OK) { free(aosz); free(atl); free(ares); err = me; goto cleanup; }
                daqr_bytes_t *res_bufs = anres ? (daqr_bytes_t *)daqr_calloc((size_t)anres, sizeof(daqr_bytes_t)) : NULL;
                if (anres && !res_bufs) { free(aosz); free(atl); free(ares); err = DAQR_ERROR_OOM; goto cleanup; }
                for (uint64_t i = 0; i < anres; i++) {
                    me = daqr_seg_get_resource(ic, seg, res_idx[ares[i]], &res_bufs[i]);
                    if (me != DAQR_OK) { free(res_bufs); free(aosz); free(atl); free(ares); err = me; goto cleanup; }
                }
                size_t ibase = sp - (size_t)anin;
                for (size_t i = 0; i < (size_t)anin; i++) daqr_add_u64(formula_work, stack[ibase + i].len, &formula_work);
                for (size_t i = 0; i < (size_t)anout; i++) daqr_add_u64(formula_work, aosz[i], &formula_work);

                daqr_bytes_t pbytes = { (uint8_t *)aparam, (size_t)apsz };
                daqr_bytes_t *aout = NULL;
                me = daqr_apply_module(wmod, stack + ibase, (size_t)anin, res_bufs, (size_t)anres,
                                       pbytes, aosz, (size_t)anout, amem, atl, (size_t)antl,
                                       ic->max_module_mem_bytes, ic->wasm_deadline_us, &aout);
                for (size_t i = 0; i < (size_t)anin; i++) free(stack[ibase + i].data);
                sp = ibase;
                free(res_bufs); free(aosz); free(atl); free(ares);
                DAQR_CHECK_GOTO(me, cleanup);
                for (size_t i = 0; i < (size_t)anout; i++) {
                    if (sp == scap) {
                        size_t nc = scap ? scap * 2 : 16;
                        daqr_bytes_t *ns = (daqr_bytes_t *)daqr_realloc_array(stack, nc, sizeof(daqr_bytes_t));
                        if (!ns) {
                            for (size_t j = i; j < (size_t)anout; j++) free(aout[j].data);
                            free(aout); err = DAQR_ERROR_OOM; goto cleanup;
                        }
                        stack = ns; scap = nc;
                    }
                    stack[sp++] = aout[i];
                }
                free(aout);
                break;
            }
            case 0x20: { // Checksum (F47, F48)
                uint64_t want;
                DAQR_ENSURE_GOTO(daqr_read_u64le(&fr, &want), DAQR_ERROR_INVALID, cleanup);
                DAQR_ENSURE_GOTO(sp >= 1, DAQR_ERROR_INVALID, cleanup); // F47
                DAQR_ENSURE_GOTO(daqr_xxh64(stack[sp - 1].data, stack[sp - 1].len, 0) == want,
                                 DAQR_ERROR_INVALID, cleanup); // F48
                daqr_add_u64(formula_work, (uint64_t)stack[sp - 1].len, &formula_work);
                break;
            }
            default: // F13, F14
                err = DAQR_ERROR_INVALID;
                goto cleanup;
        }
    }

    // F10..F12: every listed item/resource/module must be used
    for (uint64_t i = 0; i < num_blocks; i++) DAQR_ENSURE_GOTO(used_nl[i], DAQR_ERROR_INVALID, cleanup);
    for (uint64_t i = 0; i < num_res; i++)    DAQR_ENSURE_GOTO(used_res[i], DAQR_ERROR_INVALID, cleanup);
    for (uint64_t i = 0; i < num_mod; i++)    DAQR_ENSURE_GOTO(used_mod[i], DAQR_ERROR_INVALID, cleanup);

    // F49: stack height must equal num_outputs
    DAQR_ENSURE_GOTO((uint64_t)sp == num_outputs, DAQR_ERROR_INVALID, cleanup);

    // F57: check formula work <= 32 * basis + 65536 (approximate upper bound with item spans)
    for (size_t i = 0; i < sp; i++) daqr_add_u64(formula_basis, (uint64_t)stack[i].len, &formula_basis);
    for (uint64_t i = 0; i < num_blocks; i++) {
        if (nl_max_end[i] > nl_min_start[i]) daqr_add_u64(formula_basis, nl_max_end[i] - nl_min_start[i], &formula_basis);
    }
    {
        uint64_t lim;
        if (daqr_mul_u64(formula_basis, 32, &lim) && daqr_add_u64(lim, 65536, &lim)) {
            if (formula_work > lim) { err = DAQR_ERROR_RESOURCE; goto cleanup; }
        }
    }

    leaf->outputs = stack;
    leaf->evaluated = true;
    stack = NULL;
    sp = 0;

cleanup:
    for (size_t i = 0; i < sp; i++) free(stack[i].data);
    free(stack);
    free(nl_min_start); free(nl_max_end);
    free(ref_nl); free(used_nl);
    free(res_idx); free(used_res);
    free(mod_idx); free(used_mod);
    free(fdata);
    return err;
}

static daqr_error_t daqr_seg_eval_leaf(daqr_interp_ctx_t *ic, size_t seg_idx, daqr_seg_leaf_t *leaf) {
    if (leaf->evaluated) return leaf->eval_failed ? DAQR_ERROR_INVALID : DAQR_OK;
    if (leaf->is_formula) {
        daqr_error_t fe = daqr_eval_formula(ic, seg_idx, leaf);
        if (fe != DAQR_OK && ic->salvage && fe != DAQR_ERROR_OOM && fe != DAQR_ERROR_RESOURCE) {
            leaf->evaluated = true;
            leaf->eval_failed = true;
        }
        return fe;
    }
    // Leaf data block (20..37)
    daqr_segment_t *seg = &ic->segs[seg_idx];
    const daqr_raw_block_t *blk = &ic->blocks[leaf->block_idx];
    uint64_t kk = (blk->type >> 3) & 3u;
    bool comp = (kk != 0);
    bool has_dict = (kk == 2);
    bool has_csum = ((blk->type & 4u) != 0); // D2
    daqr_reader_t r = { blk->data, blk->size, 0 };
    const daqr_dict_t *dict = NULL;
    if (has_dict) {
        uint64_t didx;
        DAQR_ENSURE(daqr_read_leb128(&r, &didx, false), DAQR_ERROR_INVALID);
        DAQR_ENSURE(didx < seg->dict_count && seg->dicts[didx].block_idx < leaf->block_idx, DAQR_ERROR_INVALID); // S15
        DAQR_CHECK(daqr_seg_get_dict(ic, seg, didx, &dict));
    }
    daqr_bytes_t *out = (daqr_bytes_t *)daqr_calloc(1, sizeof(daqr_bytes_t));
    if (!out) return DAQR_ERROR_OOM;
    daqr_error_t e = daqr_decode_ext_struct(blk->data + r.pos, blk->size - r.pos, comp, has_csum, dict,
                                            UINT64_MAX, ic->max_window_bytes, &out[0].data, &out[0].len);
    if (e != DAQR_OK) {
        free(out);
        if (ic->salvage && e != DAQR_ERROR_OOM && e != DAQR_ERROR_RESOURCE) {
            leaf->evaluated = true;
            leaf->eval_failed = true;
        }
        return e;
    }
    leaf->num_outputs = 1;
    leaf->outputs = out;
    leaf->evaluated = true;
    return DAQR_OK;
}

static daqr_error_t daqr_seg_get_leaf_output(daqr_interp_ctx_t *ic, size_t seg_idx, daqr_seg_leaf_t *leaf,
                                             uint64_t out_idx, daqr_bytes_t *out) {
    DAQR_CHECK(daqr_seg_eval_leaf(ic, seg_idx, leaf));
    DAQR_ENSURE(out_idx < leaf->num_outputs, DAQR_ERROR_INVALID); // D21, D23
    out->data = (uint8_t *)daqr_malloc(leaf->outputs[out_idx].len);
    if (!out->data) return DAQR_ERROR_OOM;
    if (leaf->outputs[out_idx].len) memcpy(out->data, leaf->outputs[out_idx].data, leaf->outputs[out_idx].len);
    out->len = leaf->outputs[out_idx].len;
    return DAQR_OK;
}

// Parse segment's block list into dicts, mods, ress, non-leaf items, leaves (S11..S19, S79, S80, O25, D37)
static daqr_error_t daqr_index_segment(daqr_interp_ctx_t *ic, size_t seg_idx) {
    daqr_segment_t *seg = &ic->segs[seg_idx];
    // Count each kind first
    for (size_t bi = seg->first_block; bi < seg->end_block; bi++) {
        const daqr_raw_block_t *b = &ic->blocks[bi];
        if (!daqr_is_critical_type(b->type) || daqr_is_spacer_type(b->type)) continue;
        if (daqr_is_dict_type(b->type)) seg->dict_count++;
        else if (daqr_is_module_type(b->type)) seg->mod_count++;
        else if (daqr_is_resource_type(b->type)) seg->res_count++;
        else if (daqr_is_leaf_data_type(b->type) || daqr_is_formula_type(b->type)) seg->leaf_count++;
    }
    if (seg->dict_count) { seg->dicts = (daqr_seg_dict_t *)daqr_calloc(seg->dict_count, sizeof(daqr_seg_dict_t)); if (!seg->dicts) return DAQR_ERROR_OOM; }
    if (seg->mod_count)  { seg->mods  = (daqr_seg_mod_t *)daqr_calloc(seg->mod_count, sizeof(daqr_seg_mod_t)); if (!seg->mods) return DAQR_ERROR_OOM; }
    if (seg->res_count)  { seg->ress  = (daqr_seg_res_t *)daqr_calloc(seg->res_count, sizeof(daqr_seg_res_t)); if (!seg->ress) return DAQR_ERROR_OOM; }
    if (seg->leaf_count) { seg->leaves = (daqr_seg_leaf_t *)daqr_calloc(seg->leaf_count, sizeof(daqr_seg_leaf_t)); if (!seg->leaves) return DAQR_ERROR_OOM; }

    size_t di = 0, mi = 0, ri = 0, li = 0, nl_cap = 0;
    for (size_t bi = seg->first_block; bi < seg->end_block; bi++) {
        const daqr_raw_block_t *b = &ic->blocks[bi];
        if (!daqr_is_critical_type(b->type) || daqr_is_spacer_type(b->type)) continue;
        // S80: raw block data <= 256 MiB for non-spacer, non-leaf-data
        if (!daqr_is_leaf_data_type(b->type)) {
            DAQR_ENSURE((uint64_t)b->size <= (UINT64_C(1) << 28), DAQR_ERROR_INVALID);
        }
        if (daqr_is_dict_type(b->type)) {
            seg->dicts[di].block_idx = bi;
            seg->dicts[di].is_shorthand = (b->type == 0x50u);
            seg->dicts[di].has_entropy_tables = ((b->type & 4u) != 0);
            di++;
        } else if (daqr_is_module_type(b->type)) {
            seg->mods[mi].block_idx = bi;
            seg->mods[mi].is_shorthand = (b->type == 0x60u);
            mi++;
        } else if (daqr_is_resource_type(b->type)) {
            // S79: check decoded size <= 128 MiB upfront
            {
                DAQR_ENSURE(b->size >= 8, DAQR_ERROR_INVALID);
                daqr_reader_t xr = { b->data, b->size - 8, 0 };
                uint64_t xd = 0, xs = 0; uint8_t xw = 0;
                DAQR_ENSURE(daqr_read_leb128(&xr, &xd, false), DAQR_ERROR_INVALID);
                if (xd == 0) DAQR_ENSURE(daqr_read_leb128(&xr, &xs, false), DAQR_ERROR_INVALID);
                DAQR_ENSURE(daqr_read_u8(&xr, &xw), DAQR_ERROR_INVALID);
                size_t xcsz = (b->size - 8) - xr.pos;
                uint64_t xosz = 0;
                if (xd != 0) DAQR_ENSURE(daqr_add_u64((uint64_t)xcsz, xd, &xosz), DAQR_ERROR_INVALID);
                else { DAQR_ENSURE(xs <= (uint64_t)xcsz, DAQR_ERROR_INVALID); xosz = (uint64_t)xcsz - xs; }
                DAQR_ENSURE(xosz <= (UINT64_C(1) << 27), DAQR_ERROR_INVALID);
            }
            seg->ress[ri].block_idx = bi;
            ri++;
        } else if (daqr_is_leaf_data_type(b->type)) {
            uint64_t kk = (b->type >> 3) & 3u;
            seg->leaves[li].block_idx = bi;
            seg->leaves[li].is_formula = false;
            seg->leaves[li].has_dict = (kk == 2);
            if (kk == 2) {
                daqr_reader_t r = { b->data, b->size, 0 };
                DAQR_ENSURE(daqr_read_leb128(&r, &seg->leaves[li].dict_idx, false), DAQR_ERROR_INVALID);
            }
            li++;
        } else if (daqr_is_formula_type(b->type)) {
            seg->leaves[li].block_idx = bi;
            seg->leaves[li].is_formula = true;
            seg->leaves[li].has_dict = ((b->type & 4u) != 0);
            if (seg->leaves[li].has_dict) {
                daqr_reader_t r = { b->data, b->size, 0 };
                DAQR_ENSURE(daqr_read_leb128(&r, &seg->leaves[li].dict_idx, false), DAQR_ERROR_INVALID);
            }
            li++;
        } else if (daqr_is_nonleaf_data_type(b->type)) {
            if (seg->nl_count == nl_cap) {
                size_t nc = nl_cap ? nl_cap * 2 : 16;
                daqr_nonleaf_item_t *nn = (daqr_nonleaf_item_t *)daqr_realloc_array(seg->nl, nc, sizeof(daqr_nonleaf_item_t));
                if (!nn) return DAQR_ERROR_OOM;
                seg->nl = nn; nl_cap = nc;
            }
            seg->nl[seg->nl_count] = (daqr_nonleaf_item_t){0};
            seg->nl[seg->nl_count].block_idx = bi;
            seg->nl_count++;
        } else if (daqr_is_pointer_type(b->type)) { // D24..D37
            daqr_reader_t r = { b->data, b->size, 0 };
            uint64_t pseg, pord, psz, pcsum;
            DAQR_ENSURE(daqr_read_leb128(&r, &pseg, false) && daqr_read_leb128(&r, &pord, false) &&
                        daqr_read_leb128(&r, &psz, false) && daqr_read_u64le(&r, &pcsum) &&
                        r.pos == r.len, DAQR_ERROR_INVALID); // D24
            // D37: no duplicate (pointer_segment, pointer_ordinal) in same segment
            for (size_t k = 0; k < seg->nl_count; k++) {
                if (seg->nl[k].is_pointer && seg->nl[k].ptr_seg == pseg && seg->nl[k].ptr_ord == pord)
                    return DAQR_ERROR_INVALID;
            }
            if (seg->nl_count == nl_cap) {
                size_t nc = nl_cap ? nl_cap * 2 : 16;
                daqr_nonleaf_item_t *nn = (daqr_nonleaf_item_t *)daqr_realloc_array(seg->nl, nc, sizeof(daqr_nonleaf_item_t));
                if (!nn) return DAQR_ERROR_OOM;
                seg->nl = nn; nl_cap = nc;
            }
            daqr_nonleaf_item_t *it = &seg->nl[seg->nl_count++];
            *it = (daqr_nonleaf_item_t){0};
            it->is_pointer = true;
            it->block_idx = bi;
            it->ptr_seg = pseg; it->ptr_ord = pord; it->ptr_size = psz; it->ptr_checksum = pcsum;
        } else if (daqr_is_import_type(b->type)) { // O1..O25
            bool ext = ((b->type & 4u) != 0);
            DAQR_ENSURE(!ext || ic->is_overlay, DAQR_ERROR_INVALID); // O2
            uint8_t *dec = NULL; size_t dlen = 0;
            DAQR_CHECK(daqr_decode_ext_struct(b->data, b->size, true, true, NULL,
                                              UINT64_C(1) << 27, ic->max_window_bytes, &dec, &dlen));
            daqr_reader_t r = { dec, dlen, 0 };
            uint64_t nimp;
            if (!daqr_read_leb128(&r, &nimp, false) || nimp == 0) { free(dec); return DAQR_ERROR_INVALID; } // O3
            for (uint64_t k = 0; k < nimp; k++) {
                size_t pstart = r.pos;
                while (r.pos < r.len && r.p[r.pos] != 0) r.pos++;
                if (r.pos >= r.len) { free(dec); return DAQR_ERROR_INVALID; }
                size_t plen = r.pos - pstart;
                r.pos++; // NUL sentinel
                uint64_t ioff, isz;
                const uint8_t *icsum;
                if (!daqr_read_leb128(&r, &ioff, false) || !daqr_read_leb128(&r, &isz, false) ||
                    !daqr_read_bytes(&r, &icsum, 32)) { free(dec); return DAQR_ERROR_INVALID; }
                // O25: no duplicate (external, path, offset, size) in same segment
                for (size_t prev = 0; prev < seg->nl_count; prev++) {
                    if (seg->nl[prev].is_import && seg->nl[prev].ext_import == ext &&
                        seg->nl[prev].imp_offset == ioff && seg->nl[prev].imp_size == isz &&
                        seg->nl[prev].imp_path_len == plen &&
                        (plen == 0 || memcmp(seg->nl[prev].imp_path, dec + pstart, plen) == 0)) {
                        free(dec); return DAQR_ERROR_INVALID;
                    }
                }
                if (seg->nl_count == nl_cap) {
                    size_t nc = nl_cap ? nl_cap * 2 : 16;
                    daqr_nonleaf_item_t *nn = (daqr_nonleaf_item_t *)daqr_realloc_array(seg->nl, nc, sizeof(daqr_nonleaf_item_t));
                    if (!nn) { free(dec); return DAQR_ERROR_OOM; }
                    seg->nl = nn; nl_cap = nc;
                }
                daqr_nonleaf_item_t *it = &seg->nl[seg->nl_count++];
                *it = (daqr_nonleaf_item_t){0};
                it->is_import = true;
                it->block_idx = bi;
                it->ext_import = ext;
                it->imp_path = (uint8_t *)daqr_malloc(plen + 1);
                if (!it->imp_path) { free(dec); return DAQR_ERROR_OOM; }
                if (plen) memcpy(it->imp_path, dec + pstart, plen);
                it->imp_path[plen] = 0;
                it->imp_path_len = plen;
                it->imp_offset = ioff;
                it->imp_size = isz;
                memcpy(it->imp_checksum, icsum, 32);
            }
            if (r.pos != r.len) { free(dec); return DAQR_ERROR_INVALID; } // O24
            free(dec);
        } else {
            return DAQR_ERROR_INVALID; // Size hint block after first block, etc.
        }
    }
    return DAQR_OK;
}

static daqr_seg_leaf_t *daqr_seg_find_leaf_at(daqr_interp_ctx_t *ic, daqr_segment_t *seg, uint64_t meta_start, uint64_t rel_off) {
    if (rel_off == 0 || (rel_off & 1u) != 0 || rel_off > meta_start) return NULL;
    uint64_t target = meta_start - rel_off;
    for (size_t i = 0; i < seg->leaf_count; i++) {
        if (ic->blocks[seg->leaves[i].block_idx].start == target) return &seg->leaves[i];
    }
    return NULL;
}

// S70..S72: set extra and forks on a node
static daqr_error_t daqr_set_node_extra_and_forks(daqr_interp_ctx_t *ic, size_t seg_idx, uint64_t meta_start,
                                                  daqr_node_t *node, const daqr_cbor_t *e, bool *leaf_used, bool *any_lost) {
    if (!e || e->kind == DAQR_CBOR_NULL) return DAQR_OK;
    daqr_segment_t *seg = &ic->segs[seg_idx];
    // Clone extra without key -50 (forks)
    daqr_cbor_t *ex = (daqr_cbor_t *)daqr_calloc(1, sizeof(daqr_cbor_t));
    if (!ex) return DAQR_ERROR_OOM;
    ex->kind = DAQR_CBOR_MAP;
    for (size_t i = 0; i < e->v.map.len; i++) {
        int64_t ki;
        if (daqr_cbor_as_i64(e->v.map.entries[i].key, &ki) && ki == -50) {
            const daqr_cbor_t *fm = e->v.map.entries[i].val;
            if (fm->v.map.len > 0) {
                node->forks = (daqr_fork_t *)daqr_calloc(fm->v.map.len, sizeof(daqr_fork_t));
                if (!node->forks) { daqr_cbor_free(ex); free(ex); return DAQR_ERROR_OOM; }
                node->fork_cap = fm->v.map.len;
                for (size_t fi = 0; fi < fm->v.map.len; fi++) {
                    const daqr_cbor_t *arr = fm->v.map.entries[fi].val;
                    uint64_t foff = arr->v.arr.items[0].v.u;
                    uint64_t fout = arr->v.arr.items[1].v.u;
                    uint64_t fsz  = arr->v.arr.items[2].v.u;
                    daqr_seg_leaf_t *lf = daqr_seg_find_leaf_at(ic, seg, meta_start, foff);
                    bool flost = false;
                    daqr_bytes_t fcontent = {0};
                    if (!lf) {
                        if (!ic->salvage) { daqr_cbor_free(ex); free(ex); return DAQR_ERROR_INVALID; } // S71
                        flost = true; // R83
                    } else {
                        if (leaf_used) leaf_used[lf - seg->leaves] = true;
                        daqr_error_t fe = daqr_seg_get_leaf_output(ic, seg_idx, lf, fout, &fcontent);
                        if (fe != DAQR_OK) {
                            if (!ic->salvage || fe == DAQR_ERROR_OOM || fe == DAQR_ERROR_RESOURCE) {
                                daqr_cbor_free(ex); free(ex); return fe;
                            }
                            flost = true; // R85, R87
                        } else if ((uint64_t)fcontent.len != fsz) { // S72
                            free(fcontent.data); fcontent = (daqr_bytes_t){0};
                            if (!ic->salvage) { daqr_cbor_free(ex); free(ex); return DAQR_ERROR_INVALID; }
                            flost = true;
                        }
                    }
                    daqr_error_t ce = daqr_cbor_clone(fm->v.map.entries[fi].key, &node->forks[node->fork_count].name);
                    if (ce != DAQR_OK) { free(fcontent.data); daqr_cbor_free(ex); free(ex); return ce; }
                    node->forks[node->fork_count].content = fcontent;
                    node->forks[node->fork_count].lost = flost;
                    if (flost && any_lost) *any_lost = true;
                    node->fork_count++;
                }
            }
            continue;
        }
        daqr_error_t ce = daqr_cbor_map_set(ex, e->v.map.entries[i].key, e->v.map.entries[i].val);
        if (ce != DAQR_OK) { daqr_cbor_free(ex); free(ex); return ce; }
    }
    node->extra = ex;
    return DAQR_OK;
}

// Interpret a segment with a metadata block (S25..S76)
static daqr_error_t daqr_interpret_segment(daqr_interp_ctx_t *ic, size_t seg_idx,
                                           daqr_node_t **out_root, daqr_cbor_t *out_ext_meta) {
    daqr_segment_t *seg = &ic->segs[seg_idx];
    const daqr_raw_block_t *mblk = &ic->blocks[seg->meta_block_idx];
    bool comp = ((mblk->type & 4u) != 0);
    uint8_t *mdata = NULL; size_t mlen = 0;
    DAQR_CHECK(daqr_decode_ext_struct(mblk->data, mblk->size, comp, true, NULL,
                                      UINT64_C(1) << 27, ic->max_window_bytes, &mdata, &mlen));

    daqr_error_t err = DAQR_OK;
    daqr_reader_t r = { mdata, mlen, 0 };
    uint64_t prev_off, nmod, nres, ndict, ndir, nfile, nspec, esz, xsz;
    DAQR_ENSURE_GOTO(daqr_read_leb128(&r, &prev_off, false) &&
                     daqr_read_leb128(&r, &nmod, false) &&
                     daqr_read_leb128(&r, &nres, false) &&
                     daqr_read_leb128(&r, &ndict, false) &&
                     daqr_read_leb128(&r, &ndir, false) &&
                     daqr_read_leb128(&r, &nfile, false) &&
                     daqr_read_leb128(&r, &nspec, false) &&
                     daqr_read_leb128(&r, &esz, false) &&
                     daqr_read_leb128(&r, &xsz, false), DAQR_ERROR_INVALID, fail_mdata);

    // S30, S57: verify previous_metadata_offset
    uint64_t want_prev = (seg_idx == 0) ? (uint64_t)mblk->start + 1
                                        : (uint64_t)(mblk->start - ic->blocks[ic->segs[seg_idx - 1].meta_block_idx].start);
    DAQR_ENSURE_GOTO(prev_off == want_prev, DAQR_ERROR_INVALID, fail_mdata);

    // S31..S33, R84: counts must match segment (or >= in salvage mode)
    if (ic->salvage) {
        DAQR_ENSURE_GOTO(nmod >= seg->mod_count && nres >= seg->res_count && ndict >= seg->dict_count,
                         DAQR_ERROR_INVALID, fail_mdata);
    } else {
        DAQR_ENSURE_GOTO(nmod == seg->mod_count && nres == seg->res_count && ndict == seg->dict_count,
                         DAQR_ERROR_INVALID, fail_mdata);
    }

    uint64_t total_entries = 0;
    DAQR_ENSURE_GOTO(daqr_add_u64(ndir, nfile, &total_entries) &&
                     daqr_add_u64(total_entries, nspec, &total_entries), DAQR_ERROR_INVALID, fail_mdata);
    if (seg_idx == 0) DAQR_ENSURE_GOTO(total_entries >= 1, DAQR_ERROR_INVALID, fail_mdata); // S34
    DAQR_ENSURE_GOTO(total_entries <= ic->max_entries_per_seg, DAQR_ERROR_RESOURCE, fail_mdata); // G9

    // Check module_offsets, resource_offsets, dictionary_offsets (S28, S29, S31..S33, R84)
    for (uint64_t i = 0; i < nmod; i++) {
        uint64_t o; DAQR_ENSURE_GOTO(daqr_read_u_n(&r, prev_off, &o), DAQR_ERROR_INVALID, fail_mdata);
        if (i < seg->mod_count) {
            DAQR_ENSURE_GOTO(o == (uint64_t)(mblk->start - ic->blocks[seg->mods[i].block_idx].start),
                             DAQR_ERROR_INVALID, fail_mdata);
        }
    }
    for (uint64_t i = 0; i < nres; i++) {
        uint64_t o; DAQR_ENSURE_GOTO(daqr_read_u_n(&r, prev_off, &o), DAQR_ERROR_INVALID, fail_mdata);
        if (i < seg->res_count) {
            DAQR_ENSURE_GOTO(o == (uint64_t)(mblk->start - ic->blocks[seg->ress[i].block_idx].start),
                             DAQR_ERROR_INVALID, fail_mdata);
        }
    }
    for (uint64_t i = 0; i < ndict; i++) {
        uint64_t o; DAQR_ENSURE_GOTO(daqr_read_u_n(&r, prev_off, &o), DAQR_ERROR_INVALID, fail_mdata);
        if (i < seg->dict_count) {
            DAQR_ENSURE_GOTO(o == (uint64_t)(mblk->start - ic->blocks[seg->dicts[i].block_idx].start),
                             DAQR_ERROR_INVALID, fail_mdata);
        }
    }

    uint64_t *parents = NULL;
    uint64_t *fdict = NULL, *foff = NULL, *fout = NULL;
    uint64_t *eoffs = NULL;
    daqr_node_t **nodes = NULL;
    uint64_t *depths = NULL, *path_lens = NULL;
    bool *leaf_used = NULL;
    daqr_cbor_t ext_meta = {0};

    if (total_entries >= 2) {
        parents = (uint64_t *)daqr_calloc((size_t)(total_entries - 1), sizeof(uint64_t));
        DAQR_ENSURE_GOTO(parents != NULL, DAQR_ERROR_OOM, fail);
        for (uint64_t i = 0; i < total_entries - 1; i++) {
            DAQR_ENSURE_GOTO(daqr_read_u_n(&r, ndir, &parents[i]), DAQR_ERROR_INVALID, fail);
            uint64_t k = i + 2;
            uint64_t max_p = (k - 1 < ndir) ? (k - 1) : ndir;
            DAQR_ENSURE_GOTO(parents[i] <= max_p, DAQR_ERROR_INVALID, fail); // S36
        }
    }

    if (nfile > 0) {
        fdict = (uint64_t *)daqr_calloc((size_t)nfile, sizeof(uint64_t));
        foff  = (uint64_t *)daqr_calloc((size_t)nfile, sizeof(uint64_t));
        fout  = (uint64_t *)daqr_calloc((size_t)nfile, sizeof(uint64_t));
        DAQR_ENSURE_GOTO(fdict && foff && fout, DAQR_ERROR_OOM, fail);
        for (uint64_t i = 0; i < nfile; i++) {
            DAQR_ENSURE_GOTO(daqr_read_u_n(&r, ndict, &fdict[i]), DAQR_ERROR_INVALID, fail);
            DAQR_ENSURE_GOTO(fdict[i] <= ndict, DAQR_ERROR_INVALID, fail);
            DAQR_ENSURE_GOTO(daqr_read_u_n(&r, prev_off, &foff[i]), DAQR_ERROR_INVALID, fail);
            if (foff[i] & 1u) {
                uint64_t fo;
                DAQR_ENSURE_GOTO(daqr_read_leb128(&r, &fo, false) && daqr_add_u64(fo, 1, &fout[i]),
                                 DAQR_ERROR_INVALID, fail);
            } else {
                fout[i] = 0;
            }
        }
    }

    if (total_entries >= 2) {
        eoffs = (uint64_t *)daqr_calloc((size_t)(total_entries - 1), sizeof(uint64_t));
        DAQR_ENSURE_GOTO(eoffs != NULL, DAQR_ERROR_OOM, fail);
        for (uint64_t i = 0; i < total_entries - 1; i++) {
            DAQR_ENSURE_GOTO(daqr_read_u_n(&r, esz, &eoffs[i]), DAQR_ERROR_INVALID, fail);
        }
    }

    size_t entries_start = r.pos;
    DAQR_ENSURE_GOTO(esz <= (uint64_t)(r.len - entries_start), DAQR_ERROR_INVALID, fail);
    size_t entries_end = entries_start + (size_t)esz;
    DAQR_ENSURE_GOTO(xsz == (uint64_t)(r.len - entries_end), DAQR_ERROR_INVALID, fail); // S27

    // Parse extensible metadata (A1..A53)
    if (xsz == 0) {
        ext_meta.kind = DAQR_CBOR_MAP; // A20
    } else {
        DAQR_CHECK_GOTO(daqr_cbor_parse(mdata + entries_end, (size_t)xsz, ic->max_cbor_depth, &ext_meta), fail);
        DAQR_ENSURE_GOTO(daqr_validate_ext_metadata(&ext_meta, total_entries + 1), DAQR_ERROR_INVALID, fail);
    }
    const daqr_cbor_t *entry_extras = daqr_cbor_map_get_int(&ext_meta, -2);

    nodes = (daqr_node_t **)daqr_calloc((size_t)(total_entries + 1), sizeof(daqr_node_t *));
    depths = (uint64_t *)daqr_calloc((size_t)(total_entries + 1), sizeof(uint64_t));
    path_lens = (uint64_t *)daqr_calloc((size_t)(total_entries + 1), sizeof(uint64_t));
    leaf_used = seg->leaf_count ? (bool *)daqr_calloc(seg->leaf_count, sizeof(bool)) : NULL;
    DAQR_ENSURE_GOTO(nodes && depths && path_lens && (!seg->leaf_count || leaf_used), DAQR_ERROR_OOM, fail);

    bool any_lost = false;
    nodes[0] = daqr_node_new(DAQR_NODE_DIR);
    DAQR_ENSURE_GOTO(nodes[0] != NULL, DAQR_ERROR_OOM, fail);
    if (entry_extras && entry_extras->v.arr.len > 0) {
        DAQR_CHECK_GOTO(daqr_set_node_extra_and_forks(ic, seg_idx, mblk->start, nodes[0],
                                                      &entry_extras->v.arr.items[0], leaf_used, &any_lost), fail);
    }

    // Parse entries 1..total_entries
    daqr_reader_t er = { mdata + entries_start, (size_t)esz, 0 };
    for (uint64_t k = 1; k <= total_entries; k++) {
        if (k >= 2) {
            DAQR_ENSURE_GOTO(eoffs[k - 2] == (uint64_t)er.pos, DAQR_ERROR_INVALID, fail); // S40
        }
        size_t nstart = er.pos;
        while (er.pos < er.len && er.p[er.pos] != 0) er.pos++;
        DAQR_ENSURE_GOTO(er.pos < er.len, DAQR_ERROR_INVALID, fail);
        size_t nlen = er.pos - nstart;
        er.pos++; // NUL sentinel

        daqr_text_t name;
        DAQR_CHECK_GOTO(daqr_decode_text_field(er.p + nstart, nlen, true, &name), fail);
        uint64_t pidx = (k == 1) ? 0 : parents[k - 2];

        // G9: depth & path length limits
        depths[k] = depths[pidx] + 1;
        path_lens[k] = path_lens[pidx] + (depths[k] > 1 ? 1 : 0) + (uint64_t)nlen;
        if (depths[k] > ic->max_depth || path_lens[k] > ic->max_path_bytes) {
            daqr_text_free(&name); err = DAQR_ERROR_RESOURCE; goto fail;
        }

        const daqr_cbor_t *eextra = (entry_extras && k < entry_extras->v.arr.len)
                                    ? &entry_extras->v.arr.items[k] : NULL;
        if (eextra && eextra->kind == DAQR_CBOR_NULL) eextra = NULL;

        daqr_node_t *node = NULL;
        if (k <= ndir) {
            node = daqr_node_new(DAQR_NODE_DIR);
            if (!node) { daqr_text_free(&name); err = DAQR_ERROR_OOM; goto fail; }
        } else if (k <= ndir + nfile) {
            uint64_t fi = k - ndir - 1;
            uint64_t orig_sz;
            if (!daqr_read_leb128(&er, &orig_sz, false)) { daqr_text_free(&name); err = DAQR_ERROR_INVALID; goto fail; }
            uint64_t rel_off = foff[fi] & ~(uint64_t)1u;
            daqr_seg_leaf_t *lf = daqr_seg_find_leaf_at(ic, seg, mblk->start, rel_off);
            bool flost = false;
            daqr_bytes_t fcontent = {0};
            if (!lf) {
                if (!ic->salvage) { daqr_text_free(&name); err = DAQR_ERROR_INVALID; goto fail; } // S58
                flost = true; // R83
            } else {
                // S59, S60: file_dictionary must match leaf block's dictionary
                bool dict_ok = (fdict[fi] == 0) ? !lf->has_dict : (lf->has_dict && lf->dict_idx == fdict[fi] - 1);
                if (!dict_ok) {
                    if (!ic->salvage) { daqr_text_free(&name); err = DAQR_ERROR_INVALID; goto fail; }
                    flost = true;
                } else {
                    leaf_used[lf - seg->leaves] = true;
                    daqr_error_t fe = daqr_seg_get_leaf_output(ic, seg_idx, lf, fout[fi], &fcontent);
                    if (fe != DAQR_OK) {
                        if (!ic->salvage || fe == DAQR_ERROR_OOM || fe == DAQR_ERROR_RESOURCE) {
                            daqr_text_free(&name); err = fe; goto fail;
                        }
                        flost = true; // R85, R87
                    } else if ((uint64_t)fcontent.len != orig_sz) { // S61
                        free(fcontent.data); fcontent = (daqr_bytes_t){0};
                        if (!ic->salvage) { daqr_text_free(&name); err = DAQR_ERROR_INVALID; goto fail; }
                        flost = true;
                    }
                }
            }
            node = daqr_node_new(DAQR_NODE_FILE);
            if (!node) { free(fcontent.data); daqr_text_free(&name); err = DAQR_ERROR_OOM; goto fail; }
            node->u.file.content = fcontent;
            node->u.file.lost = flost;
            if (flost) any_lost = true;
            if (eextra) {
                const daqr_cbor_t *lg = daqr_cbor_map_get_int(eextra, -7);
                if (lg) { // S62
                    node->u.file.has_link_group = true;
                    node->u.file.link_group_is_wide = (lg->kind == DAQR_CBOR_NINT);
                    node->u.file.link_group_seg = (uint64_t)seg_idx;
                    node->u.file.link_group_val = lg->v.u;
                }
            }
        } else {
            uint64_t sk;
            if (!daqr_read_leb128(&er, &sk, false)) { daqr_text_free(&name); err = DAQR_ERROR_INVALID; goto fail; }
            if (sk == 0) { // Tombstone (S63)
                if (eextra != NULL) { daqr_text_free(&name); err = DAQR_ERROR_INVALID; goto fail; }
                node = daqr_node_new(DAQR_NODE_TOMBSTONE);
                if (!node) { daqr_text_free(&name); err = DAQR_ERROR_OOM; goto fail; }
            } else if (sk == 1) { // Link (S64)
                size_t tstart = er.pos;
                while (er.pos < er.len && er.p[er.pos] != 0) er.pos++;
                if (er.pos >= er.len) { daqr_text_free(&name); err = DAQR_ERROR_INVALID; goto fail; }
                size_t tlen = er.pos - tstart;
                er.pos++;
                if ((uint64_t)tlen > ic->max_path_bytes) { daqr_text_free(&name); err = DAQR_ERROR_RESOURCE; goto fail; }
                daqr_text_t tgt;
                daqr_error_t te = daqr_decode_text_field(er.p + tstart, tlen, false, &tgt);
                if (te != DAQR_OK) { daqr_text_free(&name); err = te; goto fail; }
                node = daqr_node_new(DAQR_NODE_LINK);
                if (!node) { daqr_text_free(&tgt); daqr_text_free(&name); err = DAQR_ERROR_OOM; goto fail; }
                node->u.link.target = tgt;
            } else if (sk == 2) { // FIFO (S65)
                node = daqr_node_new(DAQR_NODE_FIFO);
                if (!node) { daqr_text_free(&name); err = DAQR_ERROR_OOM; goto fail; }
            } else if (sk == 3 || sk == 4) { // Char/Block device (S66)
                uint64_t maj, minv;
                if (!daqr_read_leb128(&er, &maj, false) || !daqr_read_leb128(&er, &minv, false)) {
                    daqr_text_free(&name); err = DAQR_ERROR_INVALID; goto fail;
                }
                node = daqr_node_new(sk == 3 ? DAQR_NODE_CHARDEV : DAQR_NODE_BLOCKDEV);
                if (!node) { daqr_text_free(&name); err = DAQR_ERROR_OOM; goto fail; }
                node->u.dev.major = maj;
                node->u.dev.minor = minv;
            } else { // Unknown node (S39, S67)
                size_t next_off = (k < total_entries) ? (size_t)eoffs[k - 1] : er.len;
                if (next_off < er.pos || next_off > er.len) { daqr_text_free(&name); err = DAQR_ERROR_INVALID; goto fail; }
                size_t dlen = next_off - er.pos;
                node = daqr_node_new(DAQR_NODE_UNKNOWN);
                if (!node) { daqr_text_free(&name); err = DAQR_ERROR_OOM; goto fail; }
                node->u.unk.kind_id = sk;
                if (dlen > 0) {
                    node->u.unk.data.data = (uint8_t *)daqr_malloc(dlen);
                    if (!node->u.unk.data.data) { daqr_node_free(node); daqr_text_free(&name); err = DAQR_ERROR_OOM; goto fail; }
                    memcpy(node->u.unk.data.data, er.p + er.pos, dlen);
                    node->u.unk.data.len = dlen;
                }
                er.pos = next_off;
            }
        }

        if (node->kind != DAQR_NODE_TOMBSTONE && eextra) {
            daqr_error_t xe = daqr_set_node_extra_and_forks(ic, seg_idx, mblk->start, node, eextra, leaf_used, &any_lost);
            if (xe != DAQR_OK) { daqr_node_free(node); daqr_text_free(&name); err = xe; goto fail; }
        }
        // S68: duplicate child name in same parent within segment
        if (daqr_dir_find_child(nodes[pidx], &name) >= 0) {
            daqr_node_free(node); daqr_text_free(&name); err = DAQR_ERROR_INVALID; goto fail;
        }
        daqr_error_t ae = daqr_dir_add_child(nodes[pidx], name, node);
        if (ae != DAQR_OK) { daqr_node_free(node); daqr_text_free(&name); err = ae; goto fail; }
        nodes[k] = node;
    }
    DAQR_ENSURE_GOTO(er.pos == er.len, DAQR_ERROR_INVALID, fail); // S26

    // S12: every leaf block must be described by a file or fork; S17: every non-leaf item referenced
    for (size_t i = 0; i < seg->leaf_count; i++) {
        DAQR_ENSURE_GOTO(leaf_used[i], DAQR_ERROR_INVALID, fail);
    }
    if (!ic->salvage || !any_lost) { // R86
        for (size_t i = 0; i < seg->nl_count; i++) {
            DAQR_ENSURE_GOTO(seg->nl[i].referenced, DAQR_ERROR_INVALID, fail);
        }
    }

    *out_root = nodes[0];
    *out_ext_meta = ext_meta;
    ext_meta = (daqr_cbor_t){0};
    nodes[0] = NULL;

fail:
    if (nodes && nodes[0]) daqr_node_free(nodes[0]);
    free(nodes); free(depths); free(path_lens); free(leaf_used);
    free(parents); free(fdict); free(foff); free(fout); free(eoffs);
    daqr_cbor_free(&ext_meta);
fail_mdata:
    free(mdata);
    return err;
}

static void daqr_free_interp_ctx(daqr_interp_ctx_t *ic) {
    for (size_t si = 0; si < ic->seg_count; si++) {
        daqr_segment_t *seg = &ic->segs[si];
        for (size_t i = 0; i < seg->dict_count; i++) daqr_free_dict(&seg->dicts[i].dict);
        free(seg->dicts);
        for (size_t i = 0; i < seg->mod_count; i++) daqr_free_wasm_mod(&seg->mods[i].wmod);
        free(seg->mods);
        for (size_t i = 0; i < seg->res_count; i++) free(seg->ress[i].data.data);
        free(seg->ress);
        for (size_t i = 0; i < seg->nl_count; i++) {
            free(seg->nl[i].content.data);
            free(seg->nl[i].imp_path);
        }
        free(seg->nl);
        for (size_t i = 0; i < seg->leaf_count; i++) {
            if (seg->leaves[i].outputs) {
                for (uint64_t j = 0; j < seg->leaves[i].num_outputs; j++)
                    free(seg->leaves[i].outputs[j].data);
                free(seg->leaves[i].outputs);
            }
        }
        free(seg->leaves);
    }
    free(ic->segs);
    free(ic->blocks);
    daqr_node_free(ic->given);
    daqr_free_registry(&ic->dict_reg);
    daqr_free_registry(&ic->mod_reg);
}


////////////////////////////////////////////////////////////////////////////////
// 7b. Recovery, Repair & Salvage (spec/recovery.bs: R7..R100) /////////////////
////////////////////////////////////////////////////////////////////////////////

static const uint8_t DAQR_MIRROR_MAGIC[8]           = {0x02, 0xAA, 0xF5, 0xFE, 0xBA, 0x2B, 0xAE, 0x23};
static const uint8_t DAQR_OVERLAY_MIRROR_MAGIC[8]   = {0x01, 0x05, 0x34, 0xFA, 0xBD, 0x11, 0xAF, 0x53};
static const uint8_t DAQR_RECOVERY_MAGIC[8]         = {0x69, 0x0A, 0xD1, 0x79, 0xCD, 0x15, 0x7A, 0xB6};
static const uint8_t DAQR_OVERLAY_RECOVERY_MAGIC[8] = {0x45, 0xE7, 0x34, 0x55, 0xEA, 0xF2, 0xE1, 0x0D};
static const uint8_t DAQR_ENC_MIRROR_MAGIC[8]       = {0x78, 0xD7, 0x3F, 0x69, 0x0A, 0xFF, 0x44, 0x83};

typedef struct {
    uint64_t start;
    uint64_t end;
} daqr_range_t;

typedef struct {
    daqr_range_t *items;
    size_t count;
    size_t cap;
} daqr_ranges_t;

static void daqr_ranges_free(daqr_ranges_t *r) {
    free(r->items);
    *r = (daqr_ranges_t){0};
}

static bool daqr_ranges_is_empty(const daqr_ranges_t *r) {
    return r->count == 0;
}

static bool daqr_ranges_any(const daqr_ranges_t *r, uint64_t s, uint64_t e) {
    if (s >= e) return false;
    for (size_t i = 0; i < r->count; i++) {
        if (r->items[i].end <= s) continue;
        if (r->items[i].start >= e) break;
        return true;
    }
    return false;
}

static bool daqr_ranges_contains_all(const daqr_ranges_t *r, uint64_t s, uint64_t e) {
    if (s >= e) return true;
    for (size_t i = 0; i < r->count; i++) {
        if (r->items[i].end <= s) continue;
        if (r->items[i].start > s) return false;
        if (r->items[i].end >= e) return true;
        s = r->items[i].end;
    }
    return false;
}

static bool daqr_ranges_add(daqr_ranges_t *r, uint64_t s, uint64_t e) {
    if (s >= e) return true;
    size_t i = 0;
    while (i < r->count && r->items[i].end < s) i++;
    size_t j = i;
    while (j < r->count && r->items[j].start <= e) {
        if (r->items[j].start < s) s = r->items[j].start;
        if (r->items[j].end > e) e = r->items[j].end;
        j++;
    }
    if (j > i) {
        r->items[i].start = s;
        r->items[i].end = e;
        if (j > i + 1) {
            memmove(&r->items[i + 1], &r->items[j], (r->count - j) * sizeof(daqr_range_t));
            r->count -= (j - i - 1);
        }
        return true;
    }
    if (r->count == r->cap) {
        size_t nc = r->cap ? r->cap * 2 : 16;
        daqr_range_t *ni = (daqr_range_t *)daqr_realloc_array(r->items, nc, sizeof(daqr_range_t));
        if (!ni) return false;
        r->items = ni; r->cap = nc;
    }
    memmove(&r->items[i + 1], &r->items[i], (r->count - i) * sizeof(daqr_range_t));
    r->items[i].start = s;
    r->items[i].end = e;
    r->count++;
    return true;
}

static bool daqr_ranges_remove(daqr_ranges_t *r, uint64_t s, uint64_t e) {
    if (s >= e) return true;
    for (size_t i = 0; i < r->count; ) {
        if (r->items[i].end <= s) { i++; continue; }
        if (r->items[i].start >= e) break;
        if (r->items[i].start >= s && r->items[i].end <= e) {
            memmove(&r->items[i], &r->items[i + 1], (r->count - i - 1) * sizeof(daqr_range_t));
            r->count--;
        } else if (r->items[i].start < s && r->items[i].end > e) {
            if (r->count == r->cap) {
                size_t nc = r->cap ? r->cap * 2 : 16;
                daqr_range_t *ni = (daqr_range_t *)daqr_realloc_array(r->items, nc, sizeof(daqr_range_t));
                if (!ni) return false;
                r->items = ni; r->cap = nc;
            }
            uint64_t old_end = r->items[i].end;
            r->items[i].end = s;
            memmove(&r->items[i + 2], &r->items[i + 1], (r->count - i - 1) * sizeof(daqr_range_t));
            r->items[i + 1].start = e;
            r->items[i + 1].end = old_end;
            r->count++;
            break;
        } else if (r->items[i].start < s) {
            r->items[i].end = s;
            i++;
        } else {
            r->items[i].start = e;
            i++;
        }
    }
    return true;
}

typedef struct {
    uint64_t off;
    size_t len;
    uint8_t *data;
} daqr_extent_t;

typedef struct {
    daqr_extent_t *exts;
    size_t count;
    size_t cap;
    uint64_t total_len;
} daqr_sparse_t;

static void daqr_sparse_free(daqr_sparse_t *sp) {
    for (size_t i = 0; i < sp->count; i++) free(sp->exts[i].data);
    free(sp->exts);
    *sp = (daqr_sparse_t){0};
}

static bool daqr_sparse_init_copy(daqr_sparse_t *sp, const uint8_t *buf, size_t len) {
    *sp = (daqr_sparse_t){0};
    sp->total_len = (uint64_t)len;
    if (len == 0) return true;
    sp->exts = (daqr_extent_t *)daqr_calloc(4, sizeof(daqr_extent_t));
    if (!sp->exts) return false;
    sp->cap = 4;
    uint8_t *cp = (uint8_t *)daqr_malloc(len);
    if (!cp) { free(sp->exts); *sp = (daqr_sparse_t){0}; return false; }
    memcpy(cp, buf, len);
    sp->exts[0].off = 0;
    sp->exts[0].len = len;
    sp->exts[0].data = cp;
    sp->count = 1;
    return true;
}

static bool daqr_sparse_coalesce(daqr_sparse_t *sp) {
    for (size_t i = 0; i + 1 < sp->count; ) {
        if (sp->exts[i].off + (uint64_t)sp->exts[i].len == sp->exts[i + 1].off) {
            size_t nlen = sp->exts[i].len + sp->exts[i + 1].len;
            uint8_t *nd = (uint8_t *)realloc(sp->exts[i].data, nlen ? nlen : 1);
            if (!nd) return false;
            memcpy(nd + sp->exts[i].len, sp->exts[i + 1].data, sp->exts[i + 1].len);
            free(sp->exts[i + 1].data);
            sp->exts[i].data = nd;
            sp->exts[i].len = nlen;
            memmove(&sp->exts[i + 1], &sp->exts[i + 2], (sp->count - i - 2) * sizeof(daqr_extent_t));
            sp->count--;
        } else {
            i++;
        }
    }
    return true;
}

static bool daqr_sparse_punch_hole(daqr_sparse_t *sp, uint64_t s, uint64_t e) {
    if (s >= e) return true;
    for (size_t i = 0; i < sp->count; ) {
        uint64_t es = sp->exts[i].off;
        uint64_t ee = es + (uint64_t)sp->exts[i].len;
        if (ee <= s) { i++; continue; }
        if (es >= e) break;
        if (es >= s && ee <= e) {
            free(sp->exts[i].data);
            memmove(&sp->exts[i], &sp->exts[i + 1], (sp->count - i - 1) * sizeof(daqr_extent_t));
            sp->count--;
        } else if (es < s && ee > e) {
            if (sp->count == sp->cap) {
                size_t nc = sp->cap ? sp->cap * 2 : 4;
                daqr_extent_t *ne = (daqr_extent_t *)daqr_realloc_array(sp->exts, nc, sizeof(daqr_extent_t));
                if (!ne) return false;
                sp->exts = ne; sp->cap = nc;
            }
            size_t llen = (size_t)(s - es);
            size_t rlen = (size_t)(ee - e);
            uint8_t *rdata = (uint8_t *)daqr_malloc(rlen);
            if (!rdata) return false;
            memcpy(rdata, sp->exts[i].data + (size_t)(e - es), rlen);
            sp->exts[i].len = llen;
            memmove(&sp->exts[i + 2], &sp->exts[i + 1], (sp->count - i - 1) * sizeof(daqr_extent_t));
            sp->exts[i + 1].off = e;
            sp->exts[i + 1].len = rlen;
            sp->exts[i + 1].data = rdata;
            sp->count++;
            break;
        } else if (es < s) {
            sp->exts[i].len = (size_t)(s - es);
            i++;
        } else {
            size_t skip = (size_t)(e - es);
            size_t nlen = sp->exts[i].len - skip;
            memmove(sp->exts[i].data, sp->exts[i].data + skip, nlen);
            sp->exts[i].off = e;
            sp->exts[i].len = nlen;
            i++;
        }
    }
    return true;
}

static bool daqr_sparse_truncate(daqr_sparse_t *sp, uint64_t new_len) {
    if (new_len < sp->total_len) {
        if (!daqr_sparse_punch_hole(sp, new_len, sp->total_len)) return false;
    }
    sp->total_len = new_len;
    return true;
}

static bool daqr_sparse_write(daqr_sparse_t *sp, uint64_t off, const uint8_t *data, size_t len) {
    if (len == 0) {
        if (off > sp->total_len) sp->total_len = off;
        return true;
    }
    uint64_t end = off + (uint64_t)len;
    for (size_t i = 0; i < sp->count; i++) {
        uint64_t es = sp->exts[i].off;
        uint64_t ee = es + (uint64_t)sp->exts[i].len;
        if (off >= es && end <= ee) {
            memcpy(sp->exts[i].data + (size_t)(off - es), data, len);
            if (end > sp->total_len) sp->total_len = end;
            return true;
        }
    }
    if (!daqr_sparse_punch_hole(sp, off, end)) return false;
    size_t ins = 0;
    while (ins < sp->count && sp->exts[ins].off < off) ins++;
    if (sp->count == sp->cap) {
        size_t nc = sp->cap ? sp->cap * 2 : 4;
        daqr_extent_t *ne = (daqr_extent_t *)daqr_realloc_array(sp->exts, nc, sizeof(daqr_extent_t));
        if (!ne) return false;
        sp->exts = ne; sp->cap = nc;
    }
    uint8_t *cp = (uint8_t *)daqr_malloc(len);
    if (!cp) return false;
    memcpy(cp, data, len);
    memmove(&sp->exts[ins + 1], &sp->exts[ins], (sp->count - ins) * sizeof(daqr_extent_t));
    sp->exts[ins].off = off;
    sp->exts[ins].len = len;
    sp->exts[ins].data = cp;
    sp->count++;
    if (end > sp->total_len) sp->total_len = end;
    return daqr_sparse_coalesce(sp);
}

static bool daqr_sparse_read_ptr(const daqr_sparse_t *sp, uint64_t off, size_t len, const uint8_t **out_ptr) {
    if (len == 0) { *out_ptr = NULL; return off <= sp->total_len; }
    uint64_t end = off + (uint64_t)len;
    if (end < off || end > sp->total_len) return false;
    for (size_t i = 0; i < sp->count; i++) {
        uint64_t es = sp->exts[i].off;
        uint64_t ee = es + (uint64_t)sp->exts[i].len;
        if (off >= es && end <= ee) {
            *out_ptr = sp->exts[i].data + (size_t)(off - es);
            return true;
        }
        if (es > off) break;
    }
    return false;
}

static bool daqr_sparse_read_raw_block(const daqr_sparse_t *sp, uint64_t *pos, uint64_t origin,
                                       bool allow_eof_pad, daqr_raw_block_t *out, bool *out_eof_cut) {
    if (out_eof_cut) *out_eof_cut = false;
    uint64_t p = *pos;
    if (p >= sp->total_len) return false;
    for (size_t i = 0; i < sp->count; i++) {
        uint64_t es = sp->exts[i].off;
        uint64_t ee = es + (uint64_t)sp->exts[i].len;
        if (p < es) {
            out->start = p - origin;
            out->end = es - origin;
            out->next = es - origin;
            out->type = 0;
            out->data = NULL;
            out->size = 0;
            *pos = es;
            return true;
        }
        if (p < ee) {
            size_t rel = (size_t)(p - es);
            daqr_reader_t r = { sp->exts[i].data, sp->exts[i].len, rel };
            uint64_t btype;
            if (!daqr_read_leb128(&r, &btype, true)) {
                if (out_eof_cut && ee == sp->total_len && r.pos == r.len) *out_eof_cut = true;
                return false;
            }
            if (btype == UINT64_C(0x905BCB957D) || btype == UINT64_C(0x15504DCA579)) return false;
            uint64_t bsize = 0;
            uint64_t ss = btype & 3u;
            bool ok = false;
            if (ss == 0) { uint8_t v; ok = daqr_read_u8(&r, &v); bsize = v; }
            else if (ss == 1) { uint16_t v; ok = daqr_read_u16le(&r, &v); bsize = v; }
            else if (ss == 2) { uint32_t v; ok = daqr_read_u32le(&r, &v); bsize = v; }
            else { ok = daqr_read_u64le(&r, &bsize); }
            if (!ok || bsize > (uint64_t)(r.len - r.pos)) {
                if (out_eof_cut && ee == sp->total_len) *out_eof_cut = true;
                return false;
            }
            const uint8_t *data = r.p + r.pos;
            uint64_t end = es + (uint64_t)r.pos + bsize;
            uint64_t next = end;
            if (((end - p) & 1u) == 1u) {
                if (next >= ee) {
                    if (allow_eof_pad && ee == sp->total_len) {
                        next++;
                    } else {
                        if (out_eof_cut && ee == sp->total_len) *out_eof_cut = true;
                        return false;
                    }
                } else {
                    next++;
                }
            }
            out->start = p - origin;
            out->end = end - origin;
            out->next = next - origin;
            out->type = btype;
            out->data = data;
            out->size = (size_t)bsize;
            *pos = next;
            return true;
        }
    }
    out->start = p - origin;
    out->end = sp->total_len - origin;
    out->next = sp->total_len - origin;
    out->type = 0;
    out->data = NULL;
    out->size = 0;
    *pos = sp->total_len;
    return true;
}

static bool daqr_is_damaged_encrypted(const uint8_t *input, size_t input_len,
                                      const uint8_t **out_fields, bool *out_mirrored) {
    if (input_len >= 105 && memcmp(input, DAQR_ENC_HEADER_MAGIC, 8) == 0) {
        *out_fields = input + 8;
        *out_mirrored = false;
        return true;
    }
    if (input_len >= 113 && memcmp(input, DAQR_ENC_MIRROR_HDR_MAGIC, 8) == 0) {
        if (daqr_xxh64(input, 105, 0) == daqr_load_u64le(input + 105)) {
            *out_fields = input + 8;
            *out_mirrored = true;
            return true;
        }
    }
    for (size_t pos = 0; pos + 117 <= input_len; pos++) {
        if (input[pos] != DAQR_ENC_MIRROR_MAGIC[0]) continue;
        if (memcmp(input + pos, DAQR_ENC_MIRROR_MAGIC, 8) != 0) continue;
        uint32_t k = daqr_load_u32le(input + pos + 8);
        if (k == 0) continue;
        uint64_t m = (k <= 6) ? ((UINT64_C(1) << k) - 1u) : (UINT64_C(64) * (uint64_t)(k - 5) - 1u);
        uint64_t t1, t2, want;
        if (!daqr_mul_u64(65552u, m, &t1)) continue;
        if (!daqr_mul_u64(117u, (uint64_t)(k - 1), &t2)) continue;
        if (!daqr_add_u64(113u, t1, &want) || !daqr_add_u64(want, t2, &want)) continue;
        if (want != (uint64_t)pos) continue;
        if (daqr_xxh64(input + pos, 109, 0) != daqr_load_u64le(input + pos + 109)) continue;
        *out_fields = input + pos + 12;
        *out_mirrored = true;
        return true;
    }
    return false;
}

static daqr_error_t daqr_decrypt_damaged_archive(const uint8_t *input, size_t input_len,
                                                 const uint8_t *fields, bool mirrored,
                                                 const daqr_options_t *opts,
                                                 uint8_t **out_plain, size_t *out_len,
                                                 daqr_ranges_t *out_untrusted,
                                                 bool *out_cut_after_chunk) {
    *out_plain = NULL; *out_len = 0;
    *out_untrusted = (daqr_ranges_t){0};
    *out_cut_after_chunk = false;

    uint8_t lg_wf = fields[0];
    DAQR_ENSURE(lg_wf >= 0x0C && lg_wf < 0x3F, DAQR_ERROR_INVALID);
    uint8_t max_wf = (opts && opts->max_scrypt_lg_n) ? opts->max_scrypt_lg_n : 22;
    DAQR_ENSURE(lg_wf <= max_wf, DAQR_ERROR_RESOURCE);
    DAQR_ENSURE(opts && opts->has_passphrase, DAQR_ERROR_DECRYPTION);

    const uint8_t *ephem   = fields + 1;
    const uint8_t *enc_fk  = fields + 17;
    const uint8_t *hdr_mac = fields + 49;
    const uint8_t *nonce16 = fields + 81;

    uint8_t wrap_key[32];
    DAQR_CHECK(daqr_scrypt_age(opts->passphrase, opts->passphrase_len, ephem, lg_wf, wrap_key));
    uint8_t zero_nonce[12];
    memset(zero_nonce, 0, 12);
    uint8_t file_key[16];
    if (!daqr_chacha20_poly1305_decrypt(wrap_key, zero_nonce, enc_fk, 16, enc_fk + 16, file_key)) {
        return DAQR_ERROR_DECRYPTION;
    }

    char b64_ephem[32], b64_fk[64];
    daqr_base64_nopad(ephem, 16, b64_ephem);
    daqr_base64_nopad(enc_fk, 32, b64_fk);
    char age_hdr[256];
    int age_hdr_len = snprintf(age_hdr, sizeof(age_hdr),
        "age-encryption.org/v1\n-> scrypt %s %u\n%s\n---",
        b64_ephem, (unsigned)lg_wf, b64_fk);
    DAQR_ENSURE(age_hdr_len > 0 && (size_t)age_hdr_len < sizeof(age_hdr), DAQR_ERROR_INVALID);

    uint8_t mac_key[32], expected_mac[32];
    daqr_hkdf_sha256_32(file_key, 16, NULL, 0, (const uint8_t *)"header", 6, mac_key);
    daqr_hmac_sha256(mac_key, 32, (const uint8_t *)age_hdr, (size_t)age_hdr_len, expected_mac);
    DAQR_ENSURE(daqr_ct_equal(expected_mac, hdr_mac, 32), DAQR_ERROR_INVALID);

    uint8_t payload_key[32];
    daqr_hkdf_sha256_32(file_key, 16, nonce16, 16, (const uint8_t *)"payload", 7, payload_key);

    size_t hdr_len = mirrored ? 113 : 105;
    DAQR_ENSURE(input_len > hdr_len, DAQR_ERROR_INVALID);

    typedef struct { size_t off; size_t len; uint64_t idx; } daqr_chunk_span_t;
    size_t cap = 16, nchunks = 0;
    daqr_chunk_span_t *chunks = (daqr_chunk_span_t *)daqr_malloc(cap * sizeof(daqr_chunk_span_t));
    if (!chunks) return DAQR_ERROR_OOM;

    size_t p = hdr_len, rem = input_len - hdr_len;
    uint64_t ci = 0;
    size_t total_pt = 0;
    while (rem > 0) {
        if (mirrored && daqr_has_mirrored_header_before(ci)) {
            if (rem <= 117) break;
            p += 117; rem -= 117;
        }
        if (rem <= 16) break;
        size_t csz = (rem > 65552) ? 65552 : rem;
        if (nchunks == cap) {
            cap *= 2;
            daqr_chunk_span_t *nc = (daqr_chunk_span_t *)daqr_realloc_array(chunks, cap, sizeof(daqr_chunk_span_t));
            if (!nc) { free(chunks); return DAQR_ERROR_OOM; }
            chunks = nc;
        }
        chunks[nchunks].off = p;
        chunks[nchunks].len = csz;
        chunks[nchunks].idx = ci;
        nchunks++;
        total_pt += csz - 16;
        p += csz; rem -= csz; ci++;
    }
    if (nchunks == 0) { free(chunks); return DAQR_ERROR_INVALID; }

    uint8_t *plain = (uint8_t *)daqr_malloc(total_pt ? total_pt : 1);
    if (!plain) { free(chunks); return DAQR_ERROR_OOM; }
    size_t plain_pos = 0;

    for (size_t i = 0; i < nchunks; i++) {
        size_t pt_sz = chunks[i].len - 16;
        bool is_last = (i + 1 == nchunks);
        uint8_t cnonce[12];
        memset(cnonce, 0, 12);
        daqr_store_u64be(cnonce + 3, chunks[i].idx);
        cnonce[11] = is_last ? 1 : 0;
        const uint8_t *ct = input + chunks[i].off;
        bool auth = daqr_chacha20_poly1305_decrypt(payload_key, cnonce, ct, pt_sz, ct + pt_sz, plain + plain_pos);
        if (!auth && is_last) {
            cnonce[11] = 0;
            if (daqr_chacha20_poly1305_decrypt(payload_key, cnonce, ct, pt_sz, ct + pt_sz, plain + plain_pos)) {
                auth = true;
                *out_cut_after_chunk = true;
            }
        }
        if (!auth) {
            cnonce[11] = is_last ? 1 : 0;
            daqr_chacha20_xor(payload_key, cnonce, ct, pt_sz, plain + plain_pos);
            if (!daqr_ranges_add(out_untrusted, (uint64_t)plain_pos, (uint64_t)(plain_pos + pt_sz))) {
                free(plain); free(chunks); daqr_ranges_free(out_untrusted);
                return DAQR_ERROR_OOM;
            }
        }
        plain_pos += pt_sz;
    }

    free(chunks);
    *out_plain = plain;
    *out_len = plain_pos;
    return DAQR_OK;
}

static bool daqr_is_mirror_target_type(uint64_t t) {
    return (t >= 0x10u && t <= 0x12u) || (t >= 0x14u && t <= 0x16u) ||
           (t >= 0x50u && t <= 0x52u) || (t >= 0x54u && t <= 0x56u) ||
           (t >= 0x58u && t <= 0x5Au) || (t >= 0x5Cu && t <= 0x5Eu) ||
           (t >= 0x60u && t <= 0x62u) || (t >= 0x64u && t <= 0x66u) ||
           (t >= 0x70u && t <= 0x72u) || (t >= 0x74u && t <= 0x76u);
}

static bool daqr_is_mirror_block_type(uint64_t t) {
    if (t < 0xC10u || t > 0xC76u || (t & 3u) == 3u) return false;
    return daqr_is_mirror_target_type(t - 0xC00u);
}

static size_t daqr_leb128_encode(uint64_t v, uint8_t out[10]) {
    size_t n = 0;
    do {
        uint8_t b = (uint8_t)(v & 0x7Fu);
        v >>= 7;
        if (v) b |= 0x80u;
        out[n++] = b;
    } while (v);
    return n;
}

typedef struct {
    uint64_t block_start;
    uint64_t block_end;
    uint64_t implied_start;
    uint64_t target_start;
    uint64_t target_type;
    bool is_overlay;
    uint8_t *target_bytes;
    size_t target_len;
} daqr_mirror_t;

static void daqr_mirror_free(daqr_mirror_t *m) {
    free(m->target_bytes);
    *m = (daqr_mirror_t){0};
}

static bool daqr_parse_intact_mirror(const uint8_t *ext_data, size_t ext_len, uint64_t ext_off,
                                     size_t rel_start, const daqr_ranges_t *untrusted,
                                     daqr_mirror_t *out) {
    *out = (daqr_mirror_t){0};
    daqr_reader_t r = { ext_data, ext_len, rel_start };
    uint64_t btype;
    if (!daqr_read_leb128(&r, &btype, true)) return false;
    if (!daqr_is_mirror_block_type(btype)) return false;
    uint64_t ss = btype & 3u;
    uint64_t bsize = 0;
    if (ss == 0) { uint8_t v; if (!daqr_read_u8(&r, &v)) return false; bsize = v; }
    else if (ss == 1) { uint16_t v; if (!daqr_read_u16le(&r, &v)) return false; bsize = v; }
    else if (ss == 2) { uint32_t v; if (!daqr_read_u32le(&r, &v)) return false; bsize = v; }
    else return false;
    if (bsize > (uint64_t)(r.len - r.pos)) return false;
    size_t data_start = r.pos;
    size_t block_end_rel = data_start + (size_t)bsize;
    uint64_t block_start = ext_off + (uint64_t)rel_start;
    uint64_t block_end = ext_off + (uint64_t)block_end_rel;
    uint64_t block_padded_end = block_end + ((block_end - block_start) & 1u);
    if (daqr_ranges_any(untrusted, block_start, block_end)) return false;

    daqr_reader_t dr = { ext_data, block_end_rel, data_start };
    const uint8_t *magic;
    if (!daqr_read_bytes(&dr, &magic, 8)) return false;
    bool is_std = (memcmp(magic, DAQR_MIRROR_MAGIC, 8) == 0);
    bool is_ovl = (memcmp(magic, DAQR_OVERLAY_MIRROR_MAGIC, 8) == 0);
    if (!is_std && !is_ovl) return false;

    uint64_t aoff_raw, toff_raw;
    if (!daqr_read_leb128(&dr, &aoff_raw, true) || !daqr_read_leb128(&dr, &toff_raw, true)) return false;
    bool widened = (aoff_raw & 1u) != 0;
    uint64_t aoff = aoff_raw & ~UINT64_C(1);
    if (widened && (btype & 3u) == 0) return false;
    uint64_t ttype = widened ? (btype - 0xC01u) : (btype - 0xC00u);
    if (!daqr_is_mirror_target_type(ttype)) return false;
    if (aoff > block_start) return false;
    uint64_t implied_start = block_start - aoff;
    if (implied_start < 6) return false;

    if (toff_raw < 2) return false;
    bool follows = (toff_raw & 1u) != 0;
    uint64_t dist = toff_raw & ~UINT64_C(1);
    uint64_t target_start = 0;
    if (follows) {
        if (!daqr_add_u64(block_start, dist, &target_start)) return false;
    } else {
        if (dist > block_start - implied_start) return false;
        target_start = block_start - dist;
    }

    size_t hdr_csum_pos = dr.pos;
    uint64_t hdr_csum;
    if (!daqr_read_u64le(&dr, &hdr_csum)) return false;
    if (daqr_xxh64(ext_data + rel_start, hdr_csum_pos - rel_start, 0) != hdr_csum) return false;

    size_t L = block_end_rel - dr.pos;
    size_t n = (L == 0) ? 0 : (L - 8 * ((L + 263) / 264));
    size_t nchunks = (n + 255) / 256;
    if (n + 8 * nchunks != L) return false;

    uint64_t tss = ttype & 3u;
    if ((tss == 0 && n > 255) || (tss == 1 && n > 65535) || (tss == 2 && (uint64_t)n > UINT64_C(0xFFFFFFFF)))
        return false;

    uint8_t thdr[16];
    size_t tlen_hdr = daqr_leb128_encode(ttype, thdr);
    if (tss == 0) { thdr[tlen_hdr++] = (uint8_t)n; }
    else if (tss == 1) { thdr[tlen_hdr++] = (uint8_t)(n & 0xFF); thdr[tlen_hdr++] = (uint8_t)(n >> 8); }
    else { daqr_store_u32le(thdr + tlen_hdr, (uint32_t)n); tlen_hdr += 4; }
    size_t full_tlen = tlen_hdr + n;
    uint64_t target_padded_end = target_start + (uint64_t)full_tlen + ((uint64_t)full_tlen & 1u);

    if (follows) {
        if (block_padded_end > target_start) return false;
    } else {
        if (target_padded_end > block_start) return false;
    }

    const uint8_t *tdata = ext_data + dr.pos;
    const uint8_t *csums = tdata + n;
    for (size_t i = 0; i < nchunks; i++) {
        size_t clen = (n - i * 256 >= 256) ? 256 : (n - i * 256);
        if (daqr_xxh64(tdata + i * 256, clen, (uint64_t)i) != daqr_load_u64le(csums + i * 8))
            return false;
    }

    uint8_t *tb = (uint8_t *)daqr_malloc(full_tlen);
    if (!tb) return false;
    memcpy(tb, thdr, tlen_hdr);
    if (n) memcpy(tb + tlen_hdr, tdata, n);

    out->block_start = block_start;
    out->block_end = block_end;
    out->implied_start = implied_start;
    out->target_start = target_start;
    out->target_type = ttype;
    out->is_overlay = is_ovl;
    out->target_bytes = tb;
    out->target_len = full_tlen;
    return true;
}

static int daqr_cmp_mirror(const void *a, const void *b) {
    uint64_t sa = ((const daqr_mirror_t *)a)->block_start;
    uint64_t sb = ((const daqr_mirror_t *)b)->block_start;
    return (sa < sb) ? -1 : (sa > sb ? 1 : 0);
}

static bool daqr_is_parity_type(uint64_t t) { return t == 0xC1u || t == 0xC2u; }
static bool daqr_is_index_type(uint64_t t)  { return t >= 0xC4u && t <= 0xC6u; }

typedef struct {
    uint64_t block_start;
    uint64_t implied_start;
    uint64_t range_start;
    uint64_t range_length;
    uint64_t range_end;
    uint8_t lg_slice_size;
    uint64_t parity_count;
    bool is_parity;
    bool is_overlay;
    uint64_t shard_index;
    uint64_t data_shards;
    const uint8_t *payload;
    size_t payload_len;
} daqr_recblk_t;

static bool daqr_parse_intact_recovery(const uint8_t *ext_data, size_t ext_len, uint64_t ext_off,
                                       size_t rel_start, const daqr_ranges_t *untrusted,
                                       daqr_recblk_t *out) {
    *out = (daqr_recblk_t){0};
    daqr_reader_t r = { ext_data, ext_len, rel_start };
    uint64_t btype;
    if (!daqr_read_leb128(&r, &btype, true)) return false;
    bool is_par = daqr_is_parity_type(btype);
    bool is_idx = daqr_is_index_type(btype);
    if (!is_par && !is_idx) return false;
    uint64_t ss = btype & 3u;
    uint64_t bsize = 0;
    if (ss == 0) { uint8_t v; if (!daqr_read_u8(&r, &v)) return false; bsize = v; }
    else if (ss == 1) { uint16_t v; if (!daqr_read_u16le(&r, &v)) return false; bsize = v; }
    else if (ss == 2) { uint32_t v; if (!daqr_read_u32le(&r, &v)) return false; bsize = v; }
    else return false;
    if (bsize > (uint64_t)(r.len - r.pos)) return false;
    size_t data_start = r.pos;
    size_t block_end_rel = data_start + (size_t)bsize;
    uint64_t block_start = ext_off + (uint64_t)rel_start;
    uint64_t block_end = ext_off + (uint64_t)block_end_rel;
    if (daqr_ranges_any(untrusted, block_start, block_end)) return false;

    daqr_reader_t dr = { ext_data, block_end_rel, data_start };
    const uint8_t *magic;
    if (!daqr_read_bytes(&dr, &magic, 8)) return false;
    bool is_std = (memcmp(magic, DAQR_RECOVERY_MAGIC, 8) == 0);
    bool is_ovl = (memcmp(magic, DAQR_OVERLAY_RECOVERY_MAGIC, 8) == 0);
    if (!is_std && !is_ovl) return false;

    uint64_t aoff, roff, rlen, pcnt, sidx = 0;
    uint8_t lg_s;
    if (!daqr_read_leb128(&dr, &aoff, true) ||
        !daqr_read_leb128(&dr, &roff, true) ||
        !daqr_read_leb128(&dr, &rlen, true) ||
        !daqr_read_u8(&dr, &lg_s) ||
        !daqr_read_leb128(&dr, &pcnt, true)) return false;
    if ((aoff & 1u) != 0 || aoff > block_start) return false;
    uint64_t implied_start = block_start - aoff;
    if (implied_start < 6) return false;
    if (rlen == 0) return false;
    if (roff < rlen || roff > aoff) return false;
    if (lg_s < 12 || lg_s > 27) return false;
    uint64_t range_start = block_start - roff;
    uint64_t range_end = range_start + rlen;
    uint64_t S = UINT64_C(1) << lg_s;
    uint64_t o = implied_start - 6;
    uint64_t k0 = (range_start - o) / S;
    uint64_t k1 = (range_end - o + S - 1) / S;
    uint64_t n = k1 - k0;
    if (pcnt >= 1) {
        if (pcnt > 65536) return false;
        uint64_t m = 1;
        while (m < pcnt) m <<= 1;
        if (n + m > 65536) return false;
    }
    if (is_par) {
        if (pcnt == 0) return false;
        if (!daqr_read_leb128(&dr, &sidx, true) || sidx >= pcnt) return false;
    }

    size_t hdr_csum_pos = dr.pos;
    uint64_t hdr_csum;
    if (!daqr_read_u64le(&dr, &hdr_csum)) return false;
    if (daqr_xxh64(ext_data + rel_start, hdr_csum_pos - rel_start, 0) != hdr_csum) return false;

    uint64_t m_bytes = is_par ? S : (n * 8);
    uint64_t nchunks = (m_bytes + 255) / 256;
    if ((uint64_t)(block_end_rel - dr.pos) != m_bytes + 8 * nchunks) return false;

    const uint8_t *payload = ext_data + dr.pos;
    const uint8_t *csums = payload + (size_t)m_bytes;
    for (uint64_t i = 0; i < nchunks; i++) {
        size_t clen = (m_bytes - i * 256 >= 256) ? 256 : (size_t)(m_bytes - i * 256);
        if (daqr_xxh64(payload + (size_t)(i * 256), clen, i) != daqr_load_u64le(csums + (size_t)(i * 8)))
            return false;
    }

    out->block_start = block_start;
    out->implied_start = implied_start;
    out->range_start = range_start;
    out->range_length = rlen;
    out->range_end = range_end;
    out->lg_slice_size = lg_s;
    out->parity_count = pcnt;
    out->is_parity = is_par;
    out->is_overlay = is_ovl;
    out->shard_index = sidx;
    out->data_shards = n;
    out->payload = payload;
    out->payload_len = (size_t)m_bytes;
    return true;
}

typedef struct {
    uint16_t exp_tbl[131072];
    uint16_t log_tbl[65536];
    uint16_t to_std[65536];
    uint16_t from_std[65536];
} daqr_gf16_t;

static daqr_gf16_t *daqr_gf16_init(void) {
    daqr_gf16_t *gf = (daqr_gf16_t *)daqr_malloc(sizeof(daqr_gf16_t));
    if (!gf) return NULL;
    static const uint16_t beta[16] = {
        0x0001u, 0xACCAu, 0x3C0Eu, 0x163Eu, 0xC582u, 0xED2Eu, 0x914Cu, 0x4012u,
        0x6C98u, 0x10D8u, 0x6A72u, 0xB900u, 0xFDB8u, 0xFB34u, 0xFF38u, 0x991Eu
    };
    uint32_t x = 1;
    gf->log_tbl[0] = 0;
    for (uint32_t i = 0; i < 65535; i++) {
        gf->exp_tbl[i] = (uint16_t)x;
        gf->exp_tbl[i + 65535] = (uint16_t)x;
        gf->log_tbl[x] = (uint16_t)i;
        x <<= 1;
        if (x & 0x10000u) x ^= 0x1002Du;
    }
    gf->exp_tbl[131070] = 1;
    gf->exp_tbl[131071] = 2;
    gf->to_std[0] = 0;
    gf->from_std[0] = 0;
    for (uint32_t b = 0; b < 16; b++) {
        uint32_t step = 1u << b;
        uint16_t bv = beta[b];
        for (uint32_t k = 0; k < step; k++) {
            uint16_t v = (uint16_t)(gf->to_std[k] ^ bv);
            gf->to_std[k + step] = v;
            gf->from_std[v] = (uint16_t)(k + step);
        }
    }
    return gf;
}

static uint16_t daqr_gf16_mul(const daqr_gf16_t *gf, uint16_t a, uint16_t b) {
    if (a == 0 || b == 0) return 0;
    return gf->exp_tbl[(uint32_t)gf->log_tbl[a] + (uint32_t)gf->log_tbl[b]];
}

static uint16_t daqr_gf16_div(const daqr_gf16_t *gf, uint16_t a, uint16_t b) {
    if (a == 0) return 0;
    return gf->exp_tbl[(uint32_t)gf->log_tbl[a] + 65535u - (uint32_t)gf->log_tbl[b]];
}

static void daqr_rs_lagrange_row(const daqr_gf16_t *gf, uint64_t n, uint64_t m, uint64_t j, uint16_t *row) {
    uint16_t D = 1;
    for (uint64_t k = 1; k < m; k++) D = daqr_gf16_mul(gf, D, gf->to_std[k]);
    uint64_t ngroups = (n + m - 1) / m;
    for (uint64_t g = 0; g < ngroups; g++) {
        uint64_t base = (g + 1) * m;
        uint16_t N = 1;
        for (uint64_t k = 0; k < m; k++) N = daqr_gf16_mul(gf, N, gf->to_std[j ^ (base + k)]);
        uint16_t C = daqr_gf16_div(gf, N, D);
        uint64_t rlim = (g * m + m <= n) ? m : (n - g * m);
        for (uint64_t r = 0; r < rlim; r++) {
            row[g * m + r] = daqr_gf16_div(gf, C, gf->to_std[j ^ (base + r)]);
        }
    }
}

static bool daqr_rs_read_shard(const daqr_sparse_t *sp, uint64_t o, uint64_t S,
                               uint64_t range_start, uint64_t range_end, uint64_t k0, uint64_t i,
                               uint8_t *buf, uint64_t *out_in_s, uint64_t *out_in_e) {
    uint64_t ss = o + (k0 + i) * S;
    uint64_t se = ss + S;
    uint64_t in_s = (ss > range_start) ? ss : range_start;
    uint64_t in_e = (se < range_end) ? se : range_end;
    if (out_in_s) *out_in_s = in_s;
    if (out_in_e) *out_in_e = in_e;
    if (!buf) return true;
    memset(buf, 0, (size_t)S);
    const uint8_t *ptr = NULL;
    if (in_e > in_s) {
        if (!daqr_sparse_read_ptr(sp, in_s, (size_t)(in_e - in_s), &ptr)) return false;
        memcpy(buf + (size_t)(in_s - ss), ptr, (size_t)(in_e - in_s));
    }
    return true;
}

static bool daqr_restore_recovery_set(daqr_sparse_t *sp, daqr_ranges_t *untrusted,
                                      daqr_ranges_t *ever_restored, uint64_t start,
                                      const daqr_recblk_t *blks, size_t nblks,
                                      daqr_gf16_t **gf_cache, bool *out_restored_new) {
    if (nblks == 0) return true;
    uint64_t p = blks[0].parity_count;
    if (p == 0) return true;
    uint64_t range_start = blks[0].range_start;
    uint64_t range_end   = blks[0].range_end;
    uint64_t S = UINT64_C(1) << blks[0].lg_slice_size;
    uint64_t o = start - 6;
    uint64_t k0 = (range_start - o) / S;
    uint64_t n = blks[0].data_shards;
    uint64_t m = 1;
    while (m < p) m <<= 1;

    const uint8_t *hashes = NULL;
    for (size_t i = 0; i < nblks; i++) {
        if (!blks[i].is_parity) { hashes = blks[i].payload; break; }
    }

    uint64_t *erased = (uint64_t *)daqr_malloc((size_t)n * sizeof(uint64_t));
    bool *is_erased = (bool *)daqr_calloc((size_t)n, sizeof(bool));
    if (!erased || !is_erased) { free(erased); free(is_erased); return false; }
    size_t ecount = 0;

    for (uint64_t i = 0; i < n; i++) {
        uint64_t in_s, in_e;
        daqr_rs_read_shard(sp, o, S, range_start, range_end, k0, i, NULL, &in_s, &in_e);
        bool er = false;
        const uint8_t *ptr = NULL;
        if (daqr_ranges_any(untrusted, in_s, in_e)) {
            er = true;
        } else if (!daqr_sparse_read_ptr(sp, in_s, (size_t)(in_e - in_s), &ptr)) {
            er = true;
        } else if (hashes) {
            uint64_t want = daqr_load_u64le(hashes + (size_t)(i * 8));
            if (daqr_xxh64(ptr, (size_t)(in_e - in_s), 0) != want) er = true;
        }
        if (er) {
            is_erased[i] = true;
            erased[ecount++] = i;
        }
    }
    if (ecount == 0) { free(erased); free(is_erased); return true; }

    const daqr_recblk_t **pbyj = (const daqr_recblk_t **)daqr_calloc((size_t)p, sizeof(daqr_recblk_t *));
    uint64_t *qidx = (uint64_t *)daqr_malloc((size_t)p * sizeof(uint64_t));
    if (!pbyj || !qidx) { free(erased); free(is_erased); free((void *)pbyj); free(qidx); return false; }
    for (size_t i = 0; i < nblks; i++) {
        if (blks[i].is_parity && !pbyj[blks[i].shard_index]) {
            pbyj[blks[i].shard_index] = &blks[i];
        }
    }
    size_t qlen = 0;
    for (uint64_t j = 0; j < p; j++) {
        if (pbyj[j]) qidx[qlen++] = j;
    }
    if (ecount > qlen) {
        free(erased); free(is_erased); free((void *)pbyj); free(qidx);
        return true;
    }

    if (!*gf_cache) {
        *gf_cache = daqr_gf16_init();
        if (!*gf_cache) { free(erased); free(is_erased); free((void *)pbyj); free(qidx); return false; }
    }
    const daqr_gf16_t *gf = *gf_cache;

    uint16_t *M = (uint16_t *)daqr_malloc(ecount * (size_t)n * sizeof(uint16_t));
    uint16_t *A = (uint16_t *)daqr_malloc(ecount * ecount * sizeof(uint16_t));
    uint16_t *Ainv = (uint16_t *)daqr_calloc(ecount * ecount, sizeof(uint16_t));
    uint16_t *syn = (uint16_t *)daqr_calloc(ecount * (size_t)(S / 2), sizeof(uint16_t));
    uint8_t *rec = (uint8_t *)daqr_calloc(ecount * (size_t)S, 1);
    uint8_t *tmp_shard = (uint8_t *)daqr_malloc((size_t)S);
    if (!M || !A || !Ainv || !syn || !rec || !tmp_shard) {
        free(M); free(A); free(Ainv); free(syn); free(rec); free(tmp_shard);
        free(erased); free(is_erased); free((void *)pbyj); free(qidx);
        return false;
    }

    for (size_t a = 0; a < ecount; a++) {
        daqr_rs_lagrange_row(gf, n, m, qidx[a], M + a * (size_t)n);
        for (size_t b = 0; b < ecount; b++) A[a * ecount + b] = M[a * (size_t)n + (size_t)erased[b]];
        Ainv[a * ecount + a] = 1;
    }

    bool inv_ok = true;
    for (size_t col = 0; col < ecount; col++) {
        size_t piv = col;
        while (piv < ecount && A[piv * ecount + col] == 0) piv++;
        if (piv == ecount) { inv_ok = false; break; }
        if (piv != col) {
            for (size_t k = 0; k < ecount; k++) {
                uint16_t t = A[col * ecount + k]; A[col * ecount + k] = A[piv * ecount + k]; A[piv * ecount + k] = t;
                t = Ainv[col * ecount + k]; Ainv[col * ecount + k] = Ainv[piv * ecount + k]; Ainv[piv * ecount + k] = t;
            }
        }
        uint16_t inv_p = daqr_gf16_div(gf, 1, A[col * ecount + col]);
        for (size_t k = 0; k < ecount; k++) {
            A[col * ecount + k] = daqr_gf16_mul(gf, A[col * ecount + k], inv_p);
            Ainv[col * ecount + k] = daqr_gf16_mul(gf, Ainv[col * ecount + k], inv_p);
        }
        for (size_t row = 0; row < ecount; row++) {
            if (row == col) continue;
            uint16_t f = A[row * ecount + col];
            if (f == 0) continue;
            for (size_t k = 0; k < ecount; k++) {
                A[row * ecount + k] ^= daqr_gf16_mul(gf, f, A[col * ecount + k]);
                Ainv[row * ecount + k] ^= daqr_gf16_mul(gf, f, Ainv[col * ecount + k]);
            }
        }
    }

    if (inv_ok) {
        size_t nsyms = (size_t)(S / 2);
        for (size_t a = 0; a < ecount; a++) {
            const uint8_t *ps = pbyj[qidx[a]]->payload;
            uint16_t *sa = syn + a * nsyms;
            for (size_t c = 0; c < nsyms; c++) {
                size_t blk64 = (c >> 5) << 6;
                size_t off32 = c & 31u;
                uint16_t sym = (uint16_t)ps[blk64 + off32] | ((uint16_t)ps[blk64 + 32 + off32] << 8);
                sa[c] = gf->to_std[sym];
            }
        }
        for (uint64_t i = 0; i < n; i++) {
            if (is_erased[i]) continue;
            daqr_rs_read_shard(sp, o, S, range_start, range_end, k0, i, tmp_shard, NULL, NULL);
            for (size_t c = 0; c < nsyms; c++) {
                size_t blk64 = (c >> 5) << 6;
                size_t off32 = c & 31u;
                uint16_t sym = (uint16_t)tmp_shard[blk64 + off32] | ((uint16_t)tmp_shard[blk64 + 32 + off32] << 8);
                if (sym == 0) continue;
                uint16_t sv = gf->to_std[sym];
                for (size_t a = 0; a < ecount; a++) {
                    syn[a * nsyms + c] ^= daqr_gf16_mul(gf, M[a * (size_t)n + (size_t)i], sv);
                }
            }
        }
        for (size_t b = 0; b < ecount; b++) {
            uint8_t *rb = rec + b * (size_t)S;
            for (size_t c = 0; c < nsyms; c++) {
                uint16_t val = 0;
                for (size_t a = 0; a < ecount; a++) {
                    val ^= daqr_gf16_mul(gf, Ainv[b * ecount + a], syn[a * nsyms + c]);
                }
                uint16_t sym = gf->from_std[val];
                size_t blk64 = (c >> 5) << 6;
                size_t off32 = c & 31u;
                rb[blk64 + off32] = (uint8_t)(sym & 0xFFu);
                rb[blk64 + 32 + off32] = (uint8_t)(sym >> 8);
            }
        }

        bool valid = true;
        for (size_t b = 0; b < ecount && valid; b++) {
            uint64_t i = erased[b];
            uint64_t ss = o + (k0 + i) * S;
            uint64_t in_s = (ss > range_start) ? ss : range_start;
            uint64_t in_e = (ss + S < range_end) ? (ss + S) : range_end;
            const uint8_t *rb = rec + b * (size_t)S;
            for (size_t k = 0; k < (size_t)(in_s - ss); k++) if (rb[k] != 0) { valid = false; break; }
            for (size_t k = (size_t)(in_e - ss); k < (size_t)S; k++) if (rb[k] != 0) { valid = false; break; }
            if (valid && hashes) {
                uint64_t want = daqr_load_u64le(hashes + (size_t)(i * 8));
                if (daqr_xxh64(rb + (size_t)(in_s - ss), (size_t)(in_e - in_s), 0) != want) valid = false;
            }
        }

        if (valid && qlen > ecount) {
            uint16_t *mrow = (uint16_t *)daqr_malloc((size_t)n * sizeof(uint16_t));
            uint16_t *acc  = (uint16_t *)daqr_calloc(nsyms, sizeof(uint16_t));
            if (!mrow || !acc) { free(mrow); free(acc); valid = false; }
            else {
                for (size_t qi = ecount; qi < qlen && valid; qi++) {
                    daqr_rs_lagrange_row(gf, n, m, qidx[qi], mrow);
                    memset(acc, 0, nsyms * sizeof(uint16_t));
                    size_t eb_pos = 0;
                    for (uint64_t i = 0; i < n; i++) {
                        const uint8_t *sd;
                        if (is_erased[i]) {
                            sd = rec + eb_pos * (size_t)S;
                            eb_pos++;
                        } else {
                            daqr_rs_read_shard(sp, o, S, range_start, range_end, k0, i, tmp_shard, NULL, NULL);
                            sd = tmp_shard;
                        }
                        uint16_t coeff = mrow[i];
                        for (size_t c = 0; c < nsyms; c++) {
                            size_t blk64 = (c >> 5) << 6;
                            size_t off32 = c & 31u;
                            uint16_t sym = (uint16_t)sd[blk64 + off32] | ((uint16_t)sd[blk64 + 32 + off32] << 8);
                            if (sym) acc[c] ^= daqr_gf16_mul(gf, coeff, gf->to_std[sym]);
                        }
                    }
                    const uint8_t *ps = pbyj[qidx[qi]]->payload;
                    for (size_t c = 0; c < nsyms; c++) {
                        size_t blk64 = (c >> 5) << 6;
                        size_t off32 = c & 31u;
                        uint16_t sym = (uint16_t)ps[blk64 + off32] | ((uint16_t)ps[blk64 + 32 + off32] << 8);
                        if (gf->from_std[acc[c]] != sym) { valid = false; break; }
                    }
                }
                free(mrow); free(acc);
            }
        }

        if (valid) {
            for (size_t b = 0; b < ecount; b++) {
                uint64_t i = erased[b];
                uint64_t ss = o + (k0 + i) * S;
                uint64_t in_s = (ss > range_start) ? ss : range_start;
                uint64_t in_e = (ss + S < range_end) ? (ss + S) : range_end;
                if (in_e > in_s) {
                    if (!daqr_ranges_contains_all(ever_restored, in_s, in_e)) *out_restored_new = true;
                    daqr_sparse_write(sp, in_s, rec + b * (size_t)S + (size_t)(in_s - ss), (size_t)(in_e - in_s));
                    daqr_ranges_remove(untrusted, in_s, in_e);
                    daqr_ranges_add(ever_restored, in_s, in_e);
                }
            }
        }
    }

    free(M); free(A); free(Ainv); free(syn); free(rec); free(tmp_shard);
    free(erased); free(is_erased); free((void *)pbyj); free(qidx);
    return true;
}

static int daqr_cmp_u64(const void *a, const void *b) {
    uint64_t x = *(const uint64_t *)a, y = *(const uint64_t *)b;
    return (x < y) ? -1 : (x > y ? 1 : 0);
}

static bool daqr_sparse_ends_with_footer(const daqr_sparse_t *sp, const daqr_ranges_t *untrusted,
                                         uint64_t *out_fpos, uint64_t *out_meta_start) {
    if (sp->total_len < 16) return false;
    const uint8_t *tail;
    if (!daqr_sparse_read_ptr(sp, sp->total_len - 2, 2, &tail)) return false;
    uint16_t fsz = daqr_load_u16le(tail);
    if ((uint64_t)fsz + 10 > sp->total_len) return false;
    uint64_t fpos = sp->total_len - (uint64_t)fsz - 10;
    if (fpos < 6) return false;
    if (daqr_ranges_any(untrusted, fpos, sp->total_len)) return false;
    const uint8_t *fbytes;
    if (!daqr_sparse_read_ptr(sp, fpos, (size_t)fsz + 10, &fbytes)) return false;
    bool is_std = (memcmp(fbytes, DAQR_FOOTER_MAGIC, 6) == 0);
    bool is_ovl = (memcmp(fbytes, DAQR_OVERLAY_FOOTER_MAGIC, 6) == 0);
    if (!is_std && !is_ovl) return false;
    if (daqr_load_u16le(fbytes + 6) != fsz) return false;
    daqr_reader_t fr = { fbytes, (size_t)fsz + 8, 8 };
    uint64_t sh, mb;
    if (!daqr_read_leb128(&fr, &sh, false) || !daqr_read_leb128(&fr, &mb, false) || fr.pos != fr.len) return false;
    if (out_fpos) *out_fpos = fpos;
    if (out_meta_start) {
        uint64_t fstart = fpos + 8;
        *out_meta_start = (mb > 0 && mb <= fstart) ? (fstart - mb) : 0;
    }
    return true;
}

static void daqr_write_spacer_at(daqr_sparse_t *sp, uint64_t off, uint64_t len) {
    if (len < 2) { daqr_sparse_punch_hole(sp, off, off + len); return; }
    uint8_t hdr[16];
    size_t hlen = 0;
    uint64_t dlen = 0;
    if (len - 2 <= 255) { hdr[0] = 0x00; hdr[1] = (uint8_t)(len - 2); hlen = 2; dlen = len - 2; }
    else if (len - 3 <= 65535) { hdr[0] = 0x01; daqr_store_u16le(hdr + 1, (uint16_t)(len - 3)); hlen = 3; dlen = len - 3; }
    else if (len - 5 <= UINT64_C(0xFFFFFFFF)) { hdr[0] = 0x02; daqr_store_u32le(hdr + 1, (uint32_t)(len - 5)); hlen = 5; dlen = len - 5; }
    else { hdr[0] = 0x03; daqr_store_u64le(hdr + 1, len - 9); hlen = 9; dlen = len - 9; }
    uint8_t *buf = (uint8_t *)daqr_calloc((size_t)(hlen + dlen), 1);
    if (!buf) { daqr_sparse_punch_hole(sp, off, off + len); return; }
    memcpy(buf, hdr, hlen);
    daqr_sparse_write(sp, off, buf, (size_t)(hlen + dlen));
    free(buf);
}

static void daqr_write_bad_nonleaf_at(daqr_sparse_t *sp, uint64_t off, uint64_t len) {
    if (len < 10) { daqr_write_spacer_at(sp, off, len); return; }
    uint8_t hdr[8];
    size_t hlen = 0;
    uint64_t dlen = 0;
    if (len - 2 <= 255) { hdr[0] = 0x48; hdr[1] = (uint8_t)(len - 2); hlen = 2; dlen = len - 2; }
    else if (len - 3 <= 65535) { hdr[0] = 0x49; daqr_store_u16le(hdr + 1, (uint16_t)(len - 3)); hlen = 3; dlen = len - 3; }
    else { hdr[0] = 0x4A; daqr_store_u32le(hdr + 1, (uint32_t)(len - 5)); hlen = 5; dlen = len - 5; }
    uint8_t *buf = (uint8_t *)daqr_calloc((size_t)(hlen + dlen), 1);
    if (!buf) { daqr_sparse_punch_hole(sp, off, off + len); return; }
    memcpy(buf, hdr, hlen);
    uint64_t bad_csum = daqr_xxh64(buf + hlen, (size_t)(dlen - 8), 0) ^ 1u;
    daqr_store_u64le(buf + hlen + (size_t)(dlen - 8), bad_csum);
    daqr_sparse_write(sp, off, buf, (size_t)(hlen + dlen));
    free(buf);
}

static bool daqr_is_at_footer(const daqr_sparse_t *sp, uint64_t pos) {
    const uint8_t *p;
    if (!daqr_sparse_read_ptr(sp, pos, 6, &p)) return false;
    return memcmp(p, DAQR_FOOTER_MAGIC, 6) == 0 || memcmp(p, DAQR_OVERLAY_FOOTER_MAGIC, 6) == 0;
}

static void daqr_lose_untrusted_blocks(daqr_sparse_t *sp, daqr_ranges_t *untrusted,
                                       const uint64_t *known, size_t known_count) {
    uint64_t o = 6;
    while (o < sp->total_len) {
        typedef struct { uint64_t start; uint64_t next; uint64_t type; bool hdr_untrusted; bool any_untrusted; } blk_info_t;
        size_t cap = 32, cnt = 0;
        blk_info_t *blks = (blk_info_t *)daqr_malloc(cap * sizeof(blk_info_t));
        if (!blks) return;

        uint64_t pos = o;
        bool stopped_at_footer = false;
        while (pos < sp->total_len) {
            if (daqr_is_at_footer(sp, pos)) { stopped_at_footer = true; break; }
            uint64_t bstart = pos;
            daqr_raw_block_t blk;
            if (!daqr_sparse_read_raw_block(sp, &pos, 0, false, &blk, NULL)) break;
            if (cnt == cap) {
                cap *= 2;
                blk_info_t *nb = (blk_info_t *)daqr_realloc_array(blks, cap, sizeof(blk_info_t));
                if (!nb) { free(blks); return; }
                blks = nb;
            }
            uint64_t hdr_end = blk.end - (uint64_t)blk.size;
            blks[cnt].start = bstart;
            blks[cnt].next = blk.next;
            blks[cnt].type = blk.type;
            blks[cnt].hdr_untrusted = (blk.data != NULL) && daqr_ranges_any(untrusted, bstart, hdr_end);
            blks[cnt].any_untrusted = (blk.data != NULL) && daqr_ranges_any(untrusted, bstart, blk.next);
            cnt++;
        }

        bool has_s = false;
        uint64_t s = 0;
        size_t s_idx = 0;
        for (size_t i = 0; i < cnt; i++) {
            if (blks[i].hdr_untrusted) { has_s = true; s = blks[i].start; s_idx = i; break; }
        }
        if (has_s) {
            uint64_t k = sp->total_len;
            bool has_k = false;
            for (size_t i = 0; i < known_count; i++) {
                if (known[i] > s) { k = known[i]; has_k = true; break; }
            }
            bool reached_k = false;
            if (has_k) {
                for (size_t i = s_idx; i < cnt; i++) {
                    if (blks[i].next == k) { reached_k = true; break; }
                    if (blks[i].next > k) break;
                }
            }
            if (!reached_k) {
                for (size_t i = 0; i < s_idx; i++) {
                    if (blks[i].any_untrusted) {
                        uint64_t blen = blks[i].next - blks[i].start;
                        if (daqr_is_nonleaf_data_type(blks[i].type)) daqr_write_bad_nonleaf_at(sp, blks[i].start, blen);
                        else daqr_write_spacer_at(sp, blks[i].start, blen);
                        daqr_ranges_remove(untrusted, blks[i].start, blks[i].next);
                    }
                }
                daqr_sparse_punch_hole(sp, s, k);
                daqr_ranges_remove(untrusted, s, k);
                free(blks);
                o = k;
                continue;
            }
        }

        for (size_t i = 0; i < cnt; i++) {
            if (blks[i].any_untrusted) {
                uint64_t blen = blks[i].next - blks[i].start;
                if (daqr_is_nonleaf_data_type(blks[i].type)) daqr_write_bad_nonleaf_at(sp, blks[i].start, blen);
                else daqr_write_spacer_at(sp, blks[i].start, blen);
                daqr_ranges_remove(untrusted, blks[i].start, blks[i].next);
            }
        }
        if (stopped_at_footer && daqr_ranges_any(untrusted, pos, sp->total_len)) {
            daqr_sparse_truncate(sp, pos);
            daqr_ranges_remove(untrusted, pos, UINT64_MAX);
        }
        free(blks);
        break;
    }
}

static void daqr_reconstruct_footer(daqr_sparse_t *sp, daqr_ranges_t *untrusted, bool salvage) {
    const uint8_t *hdr;
    if (!daqr_sparse_read_ptr(sp, 0, 6, &hdr)) return;
    bool is_std = (memcmp(hdr, DAQR_HEADER_MAGIC, 6) == 0);
    bool is_ovl = (memcmp(hdr, DAQR_OVERLAY_HEADER_MAGIC, 6) == 0);
    if (!is_std && !is_ovl) return;

    uint64_t pos = 6;
    bool stopped_at_footer = false;
    bool stopped_at_eof = false;
    bool has_m = false;
    uint64_t m_start = 0, m_next = 0;
    bool crit_after_m = false;
    uint64_t last_next = 6;
    bool has_first_szhint10 = false;
    uint64_t first_szhint_data_off = 0;
    size_t bidx = 0;

    while (pos < sp->total_len) {
        if (daqr_is_at_footer(sp, pos)) { stopped_at_footer = true; break; }
        daqr_raw_block_t blk;
        bool eof_cut = false;
        if (!daqr_sparse_read_raw_block(sp, &pos, 0, true, &blk, &eof_cut)) {
            if (eof_cut) stopped_at_eof = true;
            break;
        }
        if (bidx == 0 && daqr_is_szhint_type(blk.type) && blk.size == 10 && blk.data != NULL) {
            has_first_szhint10 = true;
            first_szhint_data_off = blk.end - 10;
        }
        if (daqr_is_meta_type(blk.type)) {
            has_m = true;
            m_start = blk.start;
            m_next = blk.next;
            crit_after_m = false;
        } else if (has_m) {
            if (daqr_is_critical_type(blk.type) && !daqr_is_spacer_type(blk.type)) {
                crit_after_m = true;
            }
        }
        last_next = blk.next;
        bidx++;
    }
    if (!stopped_at_footer && pos >= sp->total_len) stopped_at_eof = true;

    if (stopped_at_footer) {
        const uint8_t *fhdr;
        if (daqr_sparse_read_ptr(sp, pos, 8, &fhdr)) {
            uint16_t fsz = daqr_load_u16le(fhdr + 6);
            if (pos + (uint64_t)fsz + 10 == sp->total_len && !daqr_ranges_any(untrusted, pos, sp->total_len)) {
                return;
            }
        }
    }
    if (!stopped_at_eof && !stopped_at_footer) return;
    if (!has_m) return;
    bool cut_crit = false;
    if (!stopped_at_footer && pos < sp->total_len) {
        const uint8_t *rem_p;
        size_t rem_len = (size_t)((sp->total_len - pos < 16) ? (sp->total_len - pos) : 16);
        if (daqr_sparse_read_ptr(sp, pos, rem_len, &rem_p)) {
            daqr_reader_t rr = { rem_p, rem_len, 0 };
            uint64_t ct;
            if (daqr_read_leb128(&rr, &ct, true) && daqr_is_critical_type(ct) &&
                !daqr_is_spacer_type(ct) && ct != UINT64_C(0x905BCB957D) && ct != UINT64_C(0x15504DCA579)) {
                cut_crit = true;
            }
        }
    }

    uint64_t e = last_next;
    if (crit_after_m || cut_crit) {
        if (!salvage) return;
        e = m_next;
    }

    if (e < sp->total_len) {
        daqr_sparse_truncate(sp, e);
    } else if (e > sp->total_len) {
        uint8_t z = 0;
        for (uint64_t k = sp->total_len; k < e; k++) daqr_sparse_write(sp, k, &z, 1);
    }

    uint8_t fbuf[32];
    memcpy(fbuf, is_ovl ? DAQR_OVERLAY_FOOTER_MAGIC : DAQR_FOOTER_MAGIC, 6);
    uint8_t body[20];
    size_t blen = 0;
    blen += daqr_leb128_encode(e - 6, body + blen);
    blen += daqr_leb128_encode((e + 8) - m_start, body + blen);
    daqr_store_u16le(fbuf + 6, (uint16_t)blen);
    memcpy(fbuf + 8, body, blen);
    daqr_store_u16le(fbuf + 8 + blen, (uint16_t)blen);
    daqr_ranges_remove(untrusted, e, UINT64_MAX);
    daqr_sparse_write(sp, e, fbuf, 10 + blen);

    if (has_first_szhint10) {
        uint8_t sh10[10];
        uint64_t v = e - 6;
        for (int i = 0; i < 9; i++) {
            sh10[i] = (uint8_t)((v & 0x7Fu) | 0x80u);
            v >>= 7;
        }
        sh10[9] = (uint8_t)(v & 0x01u);
        daqr_sparse_write(sp, first_szhint_data_off, sh10, 10);
    }
}

static daqr_error_t daqr_repair_or_salvage(daqr_sparse_t *sp, daqr_ranges_t *untrusted,
                                           bool was_encrypted, bool cut_after_chunk, bool salvage) {
    uint64_t start = 0;
    const uint8_t *h6;
    if (daqr_sparse_read_ptr(sp, 0, 6, &h6) &&
        (memcmp(h6, DAQR_HEADER_MAGIC, 6) == 0 || memcmp(h6, DAQR_OVERLAY_HEADER_MAGIC, 6) == 0)) {
        start = 6;
    }

    daqr_ranges_t ever_restored = {0};
    daqr_gf16_t *gf_cache = NULL;
    daqr_mirror_t *found = NULL; size_t found_cnt = 0;
    daqr_recblk_t *rfound = NULL; size_t rfound_cnt = 0;

    for (int iter = 0; iter < 64; iter++) {
        for (size_t i = 0; i < found_cnt; i++) daqr_mirror_free(&found[i]);
        free(found); found = NULL; found_cnt = 0;
        free(rfound); rfound = NULL; rfound_cnt = 0;
        size_t found_cap = 0, rfound_cap = 0;

        if (!was_encrypted) {
            for (size_t ei = 0; ei < sp->count; ei++) {
                const uint8_t *ed = sp->exts[ei].data;
                size_t el = sp->exts[ei].len;
                uint64_t eo = sp->exts[ei].off;
                for (size_t p = 3; p + 8 <= el; p++) {
                    if (ed[p] != DAQR_MIRROR_MAGIC[0] && ed[p] != DAQR_OVERLAY_MIRROR_MAGIC[0]) continue;
                    if (memcmp(ed + p, DAQR_MIRROR_MAGIC, 8) != 0 &&
                        memcmp(ed + p, DAQR_OVERLAY_MIRROR_MAGIC, 8) != 0) continue;
                    static const size_t sws[3] = {1, 2, 4};
                    for (int si = 0; si < 3; si++) {
                        size_t hdr_sz = 2 + sws[si];
                        if (p < hdr_sz) continue;
                        daqr_mirror_t m;
                        if (daqr_parse_intact_mirror(ed, el, eo, p - hdr_sz, untrusted, &m)) {
                            if (found_cnt == found_cap) {
                                size_t nc = found_cap ? found_cap * 2 : 16;
                                daqr_mirror_t *nm = (daqr_mirror_t *)daqr_realloc_array(found, nc, sizeof(daqr_mirror_t));
                                if (!nm) { daqr_mirror_free(&m); goto oom; }
                                found = nm; found_cap = nc;
                            }
                            found[found_cnt++] = m;
                            break;
                        }
                    }
                }
            }
        } else {
            uint64_t walks[2];
            size_t nwalks = 0;
            if (sp->total_len >= 6 && !daqr_ranges_any(untrusted, 0, 6)) walks[nwalks++] = 6;
            uint64_t fpos = 0, fmeta = 0;
            if (!cut_after_chunk && daqr_sparse_ends_with_footer(sp, untrusted, &fpos, &fmeta) && fmeta >= 6) {
                walks[nwalks++] = fmeta;
            }
            for (size_t wi = 0; wi < nwalks; wi++) {
                uint64_t pos = walks[wi];
                while (pos < sp->total_len) {
                    if (daqr_is_at_footer(sp, pos)) break;
                    uint64_t bstart = pos;
                    daqr_raw_block_t blk;
                    if (!daqr_sparse_read_raw_block(sp, &pos, 0, false, &blk, NULL)) break;
                    if (daqr_ranges_any(untrusted, bstart, blk.next)) break;
                    if (daqr_is_mirror_block_type(blk.type) && blk.data != NULL) {
                        for (size_t ei = 0; ei < sp->count; ei++) {
                            if (bstart >= sp->exts[ei].off && bstart < sp->exts[ei].off + sp->exts[ei].len) {
                                daqr_mirror_t m;
                                if (daqr_parse_intact_mirror(sp->exts[ei].data, sp->exts[ei].len, sp->exts[ei].off,
                                                             (size_t)(bstart - sp->exts[ei].off), untrusted, &m)) {
                                    bool dup = false;
                                    for (size_t k = 0; k < found_cnt; k++)
                                        if (found[k].block_start == m.block_start) { dup = true; break; }
                                    if (dup) { daqr_mirror_free(&m); }
                                    else {
                                        if (found_cnt == found_cap) {
                                            size_t nc = found_cap ? found_cap * 2 : 16;
                                            daqr_mirror_t *nm = (daqr_mirror_t *)daqr_realloc_array(found, nc, sizeof(daqr_mirror_t));
                                            if (!nm) { daqr_mirror_free(&m); goto oom; }
                                            found = nm; found_cap = nc;
                                        }
                                        found[found_cnt++] = m;
                                    }
                                }
                                break;
                            }
                        }
                    }
                }
            }
        }
        if (found_cnt > 1) qsort(found, found_cnt, sizeof(daqr_mirror_t), daqr_cmp_mirror);

        for (size_t ei = 0; ei < sp->count; ei++) {
            const uint8_t *ed = sp->exts[ei].data;
            size_t el = sp->exts[ei].len;
            uint64_t eo = sp->exts[ei].off;
            for (size_t p = 3; p + 8 <= el; p++) {
                if (ed[p] != DAQR_RECOVERY_MAGIC[0] && ed[p] != DAQR_OVERLAY_RECOVERY_MAGIC[0]) continue;
                if (memcmp(ed + p, DAQR_RECOVERY_MAGIC, 8) != 0 &&
                    memcmp(ed + p, DAQR_OVERLAY_RECOVERY_MAGIC, 8) != 0) continue;
                static const size_t sws[3] = {1, 2, 4};
                for (int si = 0; si < 3; si++) {
                    size_t hdr_sz = 2 + sws[si];
                    if (p < hdr_sz) continue;
                    daqr_recblk_t rb;
                    if (daqr_parse_intact_recovery(ed, el, eo, p - hdr_sz, untrusted, &rb)) {
                        if (rfound_cnt == rfound_cap) {
                            size_t nc = rfound_cap ? rfound_cap * 2 : 16;
                            daqr_recblk_t *nr = (daqr_recblk_t *)daqr_realloc_array(rfound, nc, sizeof(daqr_recblk_t));
                            if (!nr) goto oom;
                            rfound = nr; rfound_cap = nc;
                        }
                        rfound[rfound_cnt++] = rb;
                        break;
                    }
                }
            }
        }

        if (start == 0) {
            uint64_t min_s = UINT64_MAX;
            for (size_t i = 0; i < found_cnt; i++) if (found[i].implied_start < min_s) min_s = found[i].implied_start;
            for (size_t i = 0; i < rfound_cnt; i++) if (rfound[i].implied_start < min_s) min_s = rfound[i].implied_start;
            if (min_s == UINT64_MAX) break;
            start = min_s;
            size_t wf = 0;
            for (size_t i = 0; i < found_cnt; i++) {
                if (found[i].implied_start == start) found[wf++] = found[i];
                else daqr_mirror_free(&found[i]);
            }
            found_cnt = wf;
            size_t wr = 0;
            for (size_t i = 0; i < rfound_cnt; i++) {
                if (rfound[i].implied_start == start) rfound[wr++] = rfound[i];
            }
            rfound_cnt = wr;
            if (start == 6 && sp->total_len >= 6) {
                bool any_ovl = false;
                for (size_t i = 0; i < found_cnt; i++) if (found[i].is_overlay) any_ovl = true;
                for (size_t i = 0; i < rfound_cnt; i++) if (rfound[i].is_overlay) any_ovl = true;
                daqr_sparse_write(sp, 0, any_ovl ? DAQR_OVERLAY_HEADER_MAGIC : DAQR_HEADER_MAGIC, 6);
            }
        } else {
            size_t wf = 0;
            for (size_t i = 0; i < found_cnt; i++) {
                if (found[i].implied_start == start) found[wf++] = found[i];
                else daqr_mirror_free(&found[i]);
            }
            found_cnt = wf;
            size_t wr = 0;
            for (size_t i = 0; i < rfound_cnt; i++) {
                if (rfound[i].implied_start == start) rfound[wr++] = rfound[i];
            }
            rfound_cnt = wr;
        }

        for (size_t i = 0; i < found_cnt; i++) {
            uint64_t t = found[i].target_start;
            bool seen_t = false;
            for (size_t k = 0; k < i; k++) if (found[k].target_start == t) { seen_t = true; break; }
            if (seen_t) continue;

            bool already_matches = false;
            for (size_t k = i; k < found_cnt; k++) {
                if (found[k].target_start != t) continue;
                const uint8_t *cur_p;
                if (daqr_sparse_read_ptr(sp, t, found[k].target_len, &cur_p) &&
                    memcmp(cur_p, found[k].target_bytes, found[k].target_len) == 0) {
                    uint64_t clen = (uint64_t)found[k].target_len;
                    daqr_ranges_remove(untrusted, t, t + clen);
                    already_matches = true;
                    break;
                }
            }
            if (already_matches) continue;

            const uint8_t *restored = found[i].target_bytes;
            size_t rlen = found[i].target_len;
            if (was_encrypted && t + (uint64_t)rlen <= sp->total_len &&
                !daqr_ranges_any(untrusted, t, t + (uint64_t)rlen)) {
                continue;
            }

            if (sp->total_len < t) {
                if (!salvage || start != 6) continue;
                uint64_t pos = 6, e = 6;
                while (pos < sp->total_len) {
                    if (daqr_is_at_footer(sp, pos)) break;
                    daqr_raw_block_t blk;
                    if (!daqr_sparse_read_raw_block(sp, &pos, 0, false, &blk, NULL)) break;
                    e = blk.next;
                }
                if (e > t || ((t - e) & 1u) != 0) continue;
                daqr_sparse_truncate(sp, e);
                daqr_ranges_remove(untrusted, e, UINT64_MAX);
                sp->total_len = t;
            }

            daqr_sparse_write(sp, t, restored, rlen);
            uint64_t tend = t + (uint64_t)rlen;
            if ((rlen & 1u) == 1u && tend < sp->total_len) {
                uint8_t z = 0;
                daqr_sparse_write(sp, tend, &z, 1);
                tend++;
            }
            daqr_ranges_remove(untrusted, t, tend);
        }

        bool restored_new = false;
        if (rfound_cnt > 0 && start >= 6) {
            typedef struct {
                uint64_t rs, rl, re, pcnt;
                uint8_t lgs;
                size_t *idxs;
                size_t cnt, cap;
            } daqr_rset_t;
            daqr_rset_t *sets = NULL;
            size_t nsets = 0;
            for (size_t i = 0; i < rfound_cnt; i++) {
                size_t si = nsets;
                for (size_t k = 0; k < nsets; k++) {
                    if (sets[k].rs == rfound[i].range_start && sets[k].rl == rfound[i].range_length &&
                        sets[k].lgs == rfound[i].lg_slice_size && sets[k].pcnt == rfound[i].parity_count) {
                        si = k; break;
                    }
                }
                if (si == nsets) {
                    daqr_rset_t *ns = (daqr_rset_t *)daqr_realloc_array(sets, nsets + 1, sizeof(daqr_rset_t));
                    if (!ns) { for (size_t k = 0; k < nsets; k++) free(sets[k].idxs); free(sets); goto oom; }
                    sets = ns;
                    sets[si] = (daqr_rset_t){0};
                    sets[si].rs = rfound[i].range_start;
                    sets[si].rl = rfound[i].range_length;
                    sets[si].re = rfound[i].range_end;
                    sets[si].lgs = rfound[i].lg_slice_size;
                    sets[si].pcnt = rfound[i].parity_count;
                    nsets++;
                }
                if (sets[si].cnt == sets[si].cap) {
                    size_t nc = sets[si].cap ? sets[si].cap * 2 : 8;
                    size_t *ni = (size_t *)daqr_realloc_array(sets[si].idxs, nc, sizeof(size_t));
                    if (!ni) { for (size_t k = 0; k < nsets; k++) free(sets[k].idxs); free(sets); goto oom; }
                    sets[si].idxs = ni; sets[si].cap = nc;
                }
                sets[si].idxs[sets[si].cnt++] = i;
            }
            for (size_t i = 1; i < nsets; i++) {
                daqr_rset_t key = sets[i];
                size_t j = i;
                while (j > 0 && (sets[j - 1].re < key.re || (sets[j - 1].re == key.re && sets[j - 1].rs < key.rs))) {
                    sets[j] = sets[j - 1];
                    j--;
                }
                sets[j] = key;
            }
            daqr_ranges_t taken = {0};
            for (size_t si = 0; si < nsets; si++) {
                if (daqr_ranges_any(&taken, sets[si].rs, sets[si].re)) continue;
                daqr_ranges_add(&taken, sets[si].rs, sets[si].re);
                daqr_recblk_t *sblks = (daqr_recblk_t *)daqr_malloc(sets[si].cnt * sizeof(daqr_recblk_t));
                if (sblks) {
                    size_t sc = 0;
                    for (size_t k = 0; k < sets[si].cnt; k++) {
                        daqr_recblk_t rb = rfound[sets[si].idxs[k]];
                        for (size_t ei = 0; ei < sp->count; ei++) {
                            if (rb.block_start >= sp->exts[ei].off && rb.block_start < sp->exts[ei].off + sp->exts[ei].len) {
                                daqr_recblk_t fresh;
                                if (daqr_parse_intact_recovery(sp->exts[ei].data, sp->exts[ei].len, sp->exts[ei].off,
                                                               (size_t)(rb.block_start - sp->exts[ei].off), untrusted, &fresh)) {
                                    sblks[sc++] = fresh;
                                }
                                break;
                            }
                        }
                    }
                    daqr_restore_recovery_set(sp, untrusted, &ever_restored, start, sblks, sc, &gf_cache, &restored_new);
                    free(sblks);
                }
            }
            daqr_ranges_free(&taken);
            for (size_t k = 0; k < nsets; k++) free(sets[k].idxs);
            free(sets);
        }

        if (!restored_new) break;
    }

    if (salvage && start == 6 && !daqr_ranges_is_empty(untrusted)) {
        size_t kcap = found_cnt * 2 + rfound_cnt + 2;
        uint64_t *known = (uint64_t *)daqr_malloc(kcap * sizeof(uint64_t));
        if (known) {
            size_t kcnt = 0;
            for (size_t i = 0; i < found_cnt; i++) {
                known[kcnt++] = found[i].block_start;
                known[kcnt++] = found[i].target_start;
            }
            for (size_t i = 0; i < rfound_cnt; i++) known[kcnt++] = rfound[i].block_start;
            uint64_t fpos = 0;
            if (daqr_sparse_ends_with_footer(sp, untrusted, &fpos, NULL)) known[kcnt++] = fpos;
            if (kcnt > 1) qsort(known, kcnt, sizeof(uint64_t), daqr_cmp_u64);
            daqr_lose_untrusted_blocks(sp, untrusted, known, kcnt);
            free(known);
        }
    }

    if (start == 6) {
        daqr_reconstruct_footer(sp, untrusted, salvage);
    }

    for (size_t i = 0; i < found_cnt; i++) daqr_mirror_free(&found[i]);
    free(found);
    free(rfound);
    free(gf_cache);
    daqr_ranges_free(&ever_restored);
    return DAQR_OK;

oom:
    for (size_t i = 0; i < found_cnt; i++) daqr_mirror_free(&found[i]);
    free(found);
    free(rfound);
    free(gf_cache);
    daqr_ranges_free(&ever_restored);
    return DAQR_ERROR_OOM;
}

// --- Public Entry Point: daqr_interpret (S41..S56) ---
daqr_error_t daqr_interpret(const uint8_t *input, size_t input_len,
                            const daqr_options_t *opts, daqr_archive_t *out) {
    DAQR_ENSURE(input != NULL && out != NULL, DAQR_ERROR_MISUSE);
    *out = (daqr_archive_t){0};

    if (opts && opts->enable_guard_pages) {
        (void)wah_enable_guard_pages(WAH_HANDLES_FAULT);
    }

    daqr_repair_mode_t rmode = opts ? opts->repair_mode : DAQR_MODE_NORMAL;
    // Step 1 (S41..S46, R48..R55): decrypt if encrypted
    uint8_t *decrypted = NULL;
    bool was_encrypted = false;
    bool cut_after_chunk = false;
    daqr_ranges_t untrusted = {0};
    daqr_sparse_t sp = {0};
    bool use_sparse = false;

    if (rmode == DAQR_MODE_NORMAL) {
        if (input_len >= 8 && (memcmp(input, DAQR_ENC_HEADER_MAGIC, 8) == 0 ||
                               memcmp(input, DAQR_ENC_MIRROR_HDR_MAGIC, 8) == 0)) {
            size_t plen = 0;
            DAQR_CHECK(daqr_decrypt_archive(input, input_len, opts, &decrypted, &plen));
            input = decrypted;
            input_len = plen;
            was_encrypted = true;
        }
    } else {
        const uint8_t *efields = NULL;
        bool emirrored = false;
        if (daqr_is_damaged_encrypted(input, input_len, &efields, &emirrored)) {
            size_t plen = 0;
            daqr_error_t de = daqr_decrypt_damaged_archive(input, input_len, efields, emirrored, opts,
                                                           &decrypted, &plen, &untrusted, &cut_after_chunk);
            if (de != DAQR_OK) { daqr_ranges_free(&untrusted); return de; }
            if (rmode == DAQR_MODE_REPAIR && cut_after_chunk) {
                free(decrypted); daqr_ranges_free(&untrusted);
                return DAQR_ERROR_INVALID; // R55
            }
            input = decrypted;
            input_len = plen;
            was_encrypted = true;
        } else if (input_len >= 8 && (memcmp(input, DAQR_ENC_HEADER_MAGIC, 8) == 0 ||
                                      memcmp(input, DAQR_ENC_MIRROR_HDR_MAGIC, 8) == 0)) {
            return DAQR_ERROR_INVALID;
        }
        if (!daqr_sparse_init_copy(&sp, input, input_len)) {
            free(decrypted); daqr_ranges_free(&untrusted);
            return DAQR_ERROR_OOM;
        }
        daqr_error_t re = daqr_repair_or_salvage(&sp, &untrusted, was_encrypted, cut_after_chunk,
                                                 rmode == DAQR_MODE_SALVAGE);
        if (re != DAQR_OK) {
            daqr_sparse_free(&sp); daqr_ranges_free(&untrusted); free(decrypted);
            return re;
        }
        if (rmode == DAQR_MODE_REPAIR && !daqr_ranges_is_empty(&untrusted)) {
            daqr_sparse_free(&sp); daqr_ranges_free(&untrusted); free(decrypted);
            return DAQR_ERROR_INVALID;
        }
        daqr_ranges_free(&untrusted);
        use_sparse = true;
    }

    daqr_error_t err = DAQR_OK;
    daqr_interp_ctx_t ic = {0};
    daqr_archive_t empty_base = {0};
    ic.salvage = (rmode == DAQR_MODE_SALVAGE);
    ic.input = input;
    ic.input_len = input_len;
    ic.max_window_bytes     = (opts && opts->max_window_bytes)     ? opts->max_window_bytes     : (UINT64_C(1) << 27);
    ic.max_module_mem_bytes = (opts && opts->max_module_mem_bytes) ? opts->max_module_mem_bytes : (UINT64_C(1) << 29);
    ic.max_module_bytes     = (opts && opts->max_module_bytes)     ? opts->max_module_bytes     : (UINT64_C(1) << 24);
    ic.max_entries_per_seg  = (opts && opts->max_entries_per_seg)  ? opts->max_entries_per_seg  : (UINT64_C(1) << 20);
    ic.max_depth            = (opts && opts->max_depth)            ? opts->max_depth            : 1024;
    ic.max_path_bytes       = (opts && opts->max_path_bytes)       ? opts->max_path_bytes       : 32768;
    ic.max_cbor_depth       = (opts && opts->max_cbor_depth)       ? opts->max_cbor_depth       : 64;
    ic.wasm_deadline_us     = (opts && opts->wasm_deadline_us)     ? opts->wasm_deadline_us     : UINT64_C(60000000);

    if (opts && opts->dictionary_registry) daqr_load_registry_dir(opts->dictionary_registry, true, &ic.dict_reg);
    if (opts && opts->module_registry)     daqr_load_registry_dir(opts->module_registry, false, &ic.mod_reg);

    // Parse unencrypted container structure (C29..C35, S47..S49)
    uint64_t total_len = use_sparse ? sp.total_len : (uint64_t)input_len;
    DAQR_ENSURE_GOTO(total_len >= 16, DAQR_ERROR_INVALID, fail);
    const uint8_t *hdr6 = NULL;
    if (use_sparse) { DAQR_ENSURE_GOTO(daqr_sparse_read_ptr(&sp, 0, 6, &hdr6), DAQR_ERROR_INVALID, fail); }
    else hdr6 = input;
    bool hdr_std = (memcmp(hdr6, DAQR_HEADER_MAGIC, 6) == 0);
    bool hdr_ovl = (memcmp(hdr6, DAQR_OVERLAY_HEADER_MAGIC, 6) == 0);
    DAQR_ENSURE_GOTO(hdr_std || hdr_ovl, DAQR_ERROR_INVALID, fail); // C29
    ic.is_overlay = hdr_ovl;

    // Parse blocks generically up to footer
    uint64_t pos = 6;
    size_t bcap = 0;
    bool found_footer = false;
    while (pos < total_len) {
        if (use_sparse) {
            if (daqr_is_at_footer(&sp, pos)) { found_footer = true; break; }
        } else {
            if (total_len - pos >= 6 && (memcmp(input + (size_t)pos, DAQR_FOOTER_MAGIC, 6) == 0 ||
                                         memcmp(input + (size_t)pos, DAQR_OVERLAY_FOOTER_MAGIC, 6) == 0)) {
                found_footer = true;
                break;
            }
        }
        daqr_raw_block_t blk;
        if (use_sparse) {
            DAQR_ENSURE_GOTO(daqr_sparse_read_raw_block(&sp, &pos, 6, false, &blk, NULL), DAQR_ERROR_INVALID, fail);
        } else {
            size_t spos = (size_t)pos;
            DAQR_ENSURE_GOTO(daqr_read_raw_block(input, input_len, &spos, 6, &blk), DAQR_ERROR_INVALID, fail);
            pos = (uint64_t)spos;
        }
        if (ic.block_count == bcap) {
            size_t nc = bcap ? bcap * 2 : 32;
            daqr_raw_block_t *nb = (daqr_raw_block_t *)daqr_realloc_array(ic.blocks, nc, sizeof(daqr_raw_block_t));
            DAQR_ENSURE_GOTO(nb != NULL, DAQR_ERROR_OOM, fail);
            ic.blocks = nb; bcap = nc;
        }
        ic.blocks[ic.block_count++] = blk;
    }
    DAQR_ENSURE_GOTO(found_footer, DAQR_ERROR_INVALID, fail);

    // Verify footer (C30..C35, E13)
    uint64_t archive_end = pos;
    DAQR_ENSURE_GOTO(total_len - pos >= 10, DAQR_ERROR_INVALID, fail);
    const uint8_t *fbytes = NULL;
    if (use_sparse) {
        DAQR_ENSURE_GOTO(daqr_sparse_read_ptr(&sp, pos, (size_t)(total_len - pos), &fbytes), DAQR_ERROR_INVALID, fail);
    } else {
        fbytes = input + (size_t)pos;
    }
    DAQR_ENSURE_GOTO(daqr_magics_match(hdr6, fbytes), DAQR_ERROR_INVALID, fail); // C33
    uint16_t fsz = daqr_load_u16le(fbytes + 6);
    DAQR_ENSURE_GOTO(pos + (uint64_t)fsz + 10 == total_len, DAQR_ERROR_INVALID, fail); // No trailing bytes (E13)
    DAQR_ENSURE_GOTO(daqr_load_u16le(fbytes + (size_t)fsz + 8) == fsz, DAQR_ERROR_INVALID, fail); // C32
    uint64_t fstart = pos + 8;
    daqr_reader_t fr = { fbytes, (size_t)fsz + 8, 8 };
    uint64_t size_hint, meta_back;
    DAQR_ENSURE_GOTO(daqr_read_leb128(&fr, &size_hint, false) &&
                     daqr_read_leb128(&fr, &meta_back, false) &&
                     fr.pos == fr.len, DAQR_ERROR_INVALID, fail); // C30
    DAQR_ENSURE_GOTO(size_hint == (uint64_t)(archive_end - 6), DAQR_ERROR_INVALID, fail); // C31

    // Step 2 (S47, S48): Check for unsupported critical block types or unknown shorthand blocks FIRST
    for (size_t i = 0; i < ic.block_count; i++) {
        uint64_t t = ic.blocks[i].type;
        if (daqr_is_critical_type(t)) {
            // Invalid block-like types (C8..C12) are invalid, not unsupported
            if (t == 0x278u || t == 0x69u || t == UINT64_C(0x905BCB957D) || t == 0x7FCu || t == UINT64_C(0x15504DCA579))
                continue;
            if (!daqr_is_defined_critical_type(t)) { err = DAQR_ERROR_UNSUPPORTED; goto fail; } // C5, S47
            if (t == 0x50u && ic.blocks[i].size == 32 && !daqr_reg_find(&ic.dict_reg, ic.blocks[i].data)) {
                err = DAQR_ERROR_UNSUPPORTED; goto fail; // S22, S48
            }
            if (t == 0x60u && ic.blocks[i].size == 32 && !daqr_reg_find(&ic.mod_reg, ic.blocks[i].data)) {
                err = DAQR_ERROR_UNSUPPORTED; goto fail; // S22, S48
            }
        }
    }

    // Check size_hint_block (C26..C28, E12) and shorthand sizes (S20)
    size_t first_content_block = 0;
    if (ic.block_count > 0 && daqr_is_szhint_type(ic.blocks[0].type)) {
        daqr_reader_t sr = { ic.blocks[0].data, ic.blocks[0].size, 0 };
        uint64_t sh;
        DAQR_ENSURE_GOTO(daqr_read_leb128(&sr, &sh, false) && sr.pos == sr.len && sh != 0 && sh == size_hint,
                         DAQR_ERROR_INVALID, fail); // C26, C28
        first_content_block = 1;
    } else if (was_encrypted) {
        err = DAQR_ERROR_INVALID; goto fail; // E12: size_hint_block mandatory in encrypted archive
    }
    for (size_t i = 0; i < ic.block_count; i++) {
        uint64_t t = ic.blocks[i].type;
        if (i > 0 && daqr_is_szhint_type(t)) { err = DAQR_ERROR_INVALID; goto fail; } // C27
        if ((t == 0x50u || t == 0x60u) && ic.blocks[i].size != 32) { err = DAQR_ERROR_INVALID; goto fail; } // S20
        if (t == 0x278u || t == 0x69u || t == UINT64_C(0x15504DCA579)) { err = DAQR_ERROR_INVALID; goto fail; } // C8..C12
    }

    // Step 4 & 5 (S50, S51): Check base for overlay
    if (ic.is_overlay) {
        DAQR_ENSURE_GOTO(opts && opts->base && opts->base->root, DAQR_ERROR_BASE, fail); // S50
        ic.base = opts->base;
    } else {
        empty_base.root = daqr_node_new(DAQR_NODE_DIR);
        DAQR_ENSURE_GOTO(empty_base.root != NULL, DAQR_ERROR_OOM, fail);
        empty_base.extra.kind = DAQR_CBOR_MAP;
        ic.base = &empty_base;
    }

    // Partition blocks into segments (ending at metadata blocks)
    size_t meta_count = 0;
    size_t last_meta_idx = 0;
    for (size_t i = first_content_block; i < ic.block_count; i++) {
        if (daqr_is_meta_type(ic.blocks[i].type)) {
            meta_count++;
            last_meta_idx = i;
        }
    }

    if (meta_count == 0) {
        DAQR_ENSURE_GOTO(meta_back == 0, DAQR_ERROR_INVALID, fail); // C35
        // Single-file archive (C36, S52)
        ic.seg_count = 1;
        ic.segs = (daqr_segment_t *)daqr_calloc(1, sizeof(daqr_segment_t));
        DAQR_ENSURE_GOTO(ic.segs != NULL, DAQR_ERROR_OOM, fail);
        ic.segs[0].first_block = first_content_block;
        ic.segs[0].end_block = ic.block_count;
        ic.segs[0].has_meta = false;
        ic.cur_root = (daqr_node_t *)ic.base->root; // S56

        DAQR_CHECK_GOTO(daqr_index_segment(&ic, 0), fail);
        daqr_buf_t fbuf = {0};
        for (size_t li = 0; li < ic.segs[0].leaf_count; li++) {
            daqr_seg_leaf_t *lf = &ic.segs[0].leaves[li];
            daqr_error_t le = daqr_seg_eval_leaf(&ic, 0, lf);
            if (le != DAQR_OK) { free(fbuf.data); err = le; goto fail; }
            for (uint64_t oi = 0; oi < lf->num_outputs; oi++) {
                if (!daqr_buf_push(&fbuf, lf->outputs[oi].data, lf->outputs[oi].len)) {
                    free(fbuf.data); err = DAQR_ERROR_OOM; goto fail;
                }
            }
        }
        // S17: every non-leaf item referenced
        for (size_t i = 0; i < ic.segs[0].nl_count; i++) {
            if (!ic.segs[0].nl[i].referenced) { free(fbuf.data); err = DAQR_ERROR_INVALID; goto fail; }
        }
        out->root = daqr_node_new(DAQR_NODE_FILE);
        if (!out->root) { free(fbuf.data); err = DAQR_ERROR_OOM; goto fail; }
        out->root->u.file.content.data = fbuf.data;
        out->root->u.file.content.len = fbuf.len;
        out->extra.kind = DAQR_CBOR_MAP;
        goto done;
    }

    // Verify metadata_backward_offset (C34, C35, S57)
    DAQR_ENSURE_GOTO(meta_back != 0 && meta_back == (uint64_t)(fstart - (ic.blocks[last_meta_idx].start + 6)),
                     DAQR_ERROR_INVALID, fail);
    // S11: no content blocks after last metadata block
    for (size_t i = last_meta_idx + 1; i < ic.block_count; i++) {
        uint64_t t = ic.blocks[i].type;
        if (daqr_is_critical_type(t) && !daqr_is_spacer_type(t)) {
            err = DAQR_ERROR_INVALID; goto fail;
        }
    }

    // Build segment table
    ic.seg_count = meta_count;
    ic.segs = (daqr_segment_t *)daqr_calloc(meta_count, sizeof(daqr_segment_t));
    DAQR_ENSURE_GOTO(ic.segs != NULL, DAQR_ERROR_OOM, fail);
    {
        size_t s = 0, start = first_content_block;
        for (size_t i = first_content_block; i <= last_meta_idx; i++) {
            if (daqr_is_meta_type(ic.blocks[i].type)) {
                ic.segs[s].first_block = start;
                ic.segs[s].end_block = i;
                ic.segs[s].has_meta = true;
                ic.segs[s].meta_block_idx = i;
                s++;
                start = i + 1;
            }
        }
    }

    // Step 7 & 8 (S53): initialize root and archive extra from base
    if (ic.base->root->kind == DAQR_NODE_DIR) {
        DAQR_CHECK_GOTO(daqr_node_clone(ic.base->root, &out->root), fail);
    } else {
        out->root = daqr_node_new(DAQR_NODE_DIR);
        DAQR_ENSURE_GOTO(out->root != NULL, DAQR_ERROR_OOM, fail);
    }
    if (ic.base->extra.kind == DAQR_CBOR_MAP) {
        DAQR_CHECK_GOTO(daqr_cbor_clone(&ic.base->extra, &out->extra), fail);
    } else {
        out->extra.kind = DAQR_CBOR_MAP;
    }

    // Step 9 (S54, S55): interpret and merge each segment in order
    for (size_t s = 0; s < ic.seg_count; s++) {
        ic.cur_root = out->root;
        DAQR_CHECK_GOTO(daqr_index_segment(&ic, s), fail);
        daqr_node_t *seg_root = NULL;
        daqr_cbor_t seg_ext = {0};
        DAQR_CHECK_GOTO(daqr_interpret_segment(&ic, s, &seg_root, &seg_ext), fail);
        if (!ic.given) {
            ic.given = daqr_node_new(DAQR_NODE_DIR);
            if (!ic.given) { daqr_node_free(seg_root); daqr_cbor_free(&seg_ext); err = DAQR_ERROR_OOM; goto fail; }
        }
        daqr_error_t me = daqr_given_record(ic.given, seg_root);
        if (me == DAQR_OK) me = daqr_merge_dirs(out->root, seg_root);
        daqr_node_free(seg_root);
        if (me != DAQR_OK) { daqr_cbor_free(&seg_ext); err = me; goto fail; }
        // S55: merge top-level extensible metadata excluding entry-extras(-2), segment-status(-3), journal(-4)
        for (size_t i = 0; i < seg_ext.v.map.len; i++) {
            int64_t ki;
            if (daqr_cbor_as_i64(seg_ext.v.map.entries[i].key, &ki) && (ki == -2 || ki == -3 || ki == -4))
                continue;
            me = daqr_cbor_map_set(&out->extra, seg_ext.v.map.entries[i].key, seg_ext.v.map.entries[i].val);
            if (me != DAQR_OK) { daqr_cbor_free(&seg_ext); err = me; goto fail; }
        }
        daqr_cbor_free(&seg_ext);
    }

done:
    daqr_free_archive(&empty_base);
    daqr_free_interp_ctx(&ic);
    daqr_sparse_free(&sp);
    free(decrypted);
    return DAQR_OK;

fail:
    daqr_free_archive(out);
    daqr_free_archive(&empty_base);
    daqr_free_interp_ctx(&ic);
    daqr_sparse_free(&sp);
    free(decrypted);
    return err;
}

////////////////////////////////////////////////////////////////////////////////
// 8. Multi-Platform Safe Extraction & Base Reader (X1..X18, O17..O21) /////////
////////////////////////////////////////////////////////////////////////////////

static void daqr_print_escaped_path(const uint8_t *b, size_t len, FILE *out) {
    for (size_t i = 0; i < len; ) {
        if (b[i] >= 0x20 && b[i] < 0x7F) { fputc((int)b[i++], out); continue; }
        // Try valid UTF-8 sequence (2..4 bytes)
        size_t ulen = 0;
        if (b[i] >= 0xC2 && b[i] <= 0xDF && i + 2 <= len && daqr_validate_utf8_or_wtf8(b + i, 2, false, NULL)) ulen = 2;
        else if (b[i] >= 0xE0 && b[i] <= 0xEF && i + 3 <= len && daqr_validate_utf8_or_wtf8(b + i, 3, false, NULL)) ulen = 3;
        else if (b[i] >= 0xF0 && b[i] <= 0xF4 && i + 4 <= len && daqr_validate_utf8_or_wtf8(b + i, 4, false, NULL)) ulen = 4;
        if (ulen) { fwrite(b + i, 1, ulen, out); i += ulen; }
        else { fprintf(out, "%%%02X", (unsigned)b[i++]); }
    }
}

static void daqr_warn_path(const daqr_options_t *opts, const uint8_t *path, size_t plen, const char *msg) {
    if (opts && opts->quiet) return;
    fputs("daqr: ", stderr);
    daqr_print_escaped_path(path, plen, stderr);
    fprintf(stderr, ": %s\n", msg);
}

// X10, X18: Check if a symlink target escapes destination directory by resolving through archive value (<= 40 hops).
// Also optionally reports whether the resolved target is a directory node (for Windows X12).
static bool daqr_link_escapes_archive(const daqr_node_t *root,
                                      const daqr_text_t *parent_comps, size_t parent_depth,
                                      const daqr_text_t *target,
                                      bool *out_is_dir) {
    if (out_is_dir) *out_is_dir = false;
    if (target->len == 0) return true;
    // Absolute POSIX path or Windows drive/UNC/root path
    if (target->bytes[0] == '/' || target->bytes[0] == '\\') return true;
    if (target->len >= 2 && isalpha((unsigned char)target->bytes[0]) && target->bytes[1] == ':') return true;

    // Maintain current path components (borrowed pointers into archive tree or allocated slices)
    typedef struct { daqr_text_t t; bool owned; } comp_t;
    comp_t *cur = NULL;
    size_t cur_len = 0, cur_cap = 0;
    // Queue of remaining components to process (from target and expanded symlinks)
    typedef struct { const uint8_t *b; size_t len; daqr_text_encoding_t enc; } tok_t;
    tok_t *rem = NULL;
    size_t rem_len = 0, rem_cap = 0;

    bool escapes = false;
    int hops = 0;

    if (parent_depth > 0) {
        cur = (comp_t *)daqr_calloc(parent_depth, sizeof(comp_t));
        if (!cur) return true;
        cur_cap = parent_depth;
        for (size_t i = 0; i < parent_depth; i++) { cur[i].t = parent_comps[i]; cur[i].owned = false; }
        cur_len = parent_depth;
    }

    // Split `target` by '/' and push in reverse onto `rem` stack
    {
        size_t pos = 0;
        tok_t *tmp = NULL; size_t tlen = 0, tcap = 0;
        while (pos < target->len) {
            size_t s = pos;
            while (s < target->len && target->bytes[s] != '/') s++;
            if (s > pos) {
                if (tlen == tcap) {
                    size_t nc = tcap ? tcap * 2 : 16;
                    tok_t *nt = (tok_t *)daqr_realloc_array(tmp, nc, sizeof(tok_t));
                    if (!nt) { free(tmp); escapes = true; goto done; }
                    tmp = nt; tcap = nc;
                }
                tmp[tlen].b = target->bytes + pos;
                tmp[tlen].len = s - pos;
                tmp[tlen].enc = target->encoding;
                tlen++;
            }
            pos = s + 1;
        }
        if (tlen > 0) {
            rem = (tok_t *)daqr_calloc(tlen, sizeof(tok_t));
            if (!rem) { free(tmp); escapes = true; goto done; }
            rem_cap = tlen;
            for (size_t i = 0; i < tlen; i++) rem[rem_len++] = tmp[tlen - 1 - i];
        }
        free(tmp);
    }

    while (rem_len > 0) {
        tok_t tk = rem[--rem_len];
        if (tk.len == 1 && tk.b[0] == '.') continue;
        if (tk.len == 2 && tk.b[0] == '.' && tk.b[1] == '.') {
            if (cur_len == 0) { escapes = true; goto done; } // Escaped above destination!
            if (cur[cur_len - 1].owned) free(cur[cur_len - 1].t.bytes);
            cur_len--;
            continue;
        }
        // Append component to `cur`
        if (cur_len == cur_cap) {
            size_t nc = cur_cap ? cur_cap * 2 : 16;
            comp_t *nc_arr = (comp_t *)daqr_realloc_array(cur, nc, sizeof(comp_t));
            if (!nc_arr) { escapes = true; goto done; }
            cur = nc_arr; cur_cap = nc;
        }
        cur[cur_len].t.encoding = tk.enc;
        cur[cur_len].t.bytes = (uint8_t *)tk.b;
        cur[cur_len].t.len = tk.len;
        cur[cur_len].owned = false;
        cur_len++;

        // Walk from `root` along `cur` to see if current path is a symlink in archive
        const daqr_node_t *node = root;
        for (size_t i = 0; i < cur_len && node; i++) {
            if (node->kind != DAQR_NODE_DIR) { node = NULL; break; }
            ptrdiff_t ci = daqr_dir_find_child(node, &cur[i].t);
            node = (ci >= 0) ? node->u.dir.children[ci].node : NULL;
        }
        if (node && node->kind == DAQR_NODE_LINK) {
            hops++;
            if (hops > 40) { escapes = true; goto done; } // X18
            const daqr_text_t *lt = &node->u.link.target;
            if (lt->len == 0 || lt->bytes[0] == '/' || lt->bytes[0] == '\\' ||
                (lt->len >= 2 && isalpha((unsigned char)lt->bytes[0]) && lt->bytes[1] == ':')) {
                escapes = true; goto done;
            }
            // Pop link name itself
            if (cur[cur_len - 1].owned) free(cur[cur_len - 1].t.bytes);
            cur_len--;
            // Push link target components in reverse onto `rem`
            size_t pos = 0;
            tok_t *tmp = NULL; size_t tlen = 0, tcap = 0;
            while (pos < lt->len) {
                size_t s = pos;
                while (s < lt->len && lt->bytes[s] != '/') s++;
                if (s > pos) {
                    if (tlen == tcap) {
                        size_t nc = tcap ? tcap * 2 : 16;
                        tok_t *nt = (tok_t *)daqr_realloc_array(tmp, nc, sizeof(tok_t));
                        if (!nt) { free(tmp); escapes = true; goto done; }
                        tmp = nt; tcap = nc;
                    }
                    tmp[tlen].b = lt->bytes + pos;
                    tmp[tlen].len = s - pos;
                    tmp[tlen].enc = lt->encoding;
                    tlen++;
                }
                pos = s + 1;
            }
            for (size_t i = 0; i < tlen; i++) {
                if (rem_len == rem_cap) {
                    size_t nc = rem_cap ? rem_cap * 2 : 16;
                    tok_t *nr = (tok_t *)daqr_realloc_array(rem, nc, sizeof(tok_t));
                    if (!nr) { free(tmp); escapes = true; goto done; }
                    rem = nr; rem_cap = nc;
                }
                rem[rem_len++] = tmp[tlen - 1 - i];
            }
            free(tmp);
        }
    }

    // Check if final node is a directory
    if (out_is_dir) {
        const daqr_node_t *node = root;
        for (size_t i = 0; i < cur_len && node; i++) {
            if (node->kind != DAQR_NODE_DIR) { node = NULL; break; }
            ptrdiff_t ci = daqr_dir_find_child(node, &cur[i].t);
            node = (ci >= 0) ? node->u.dir.children[ci].node : NULL;
        }
        *out_is_dir = (node && node->kind == DAQR_NODE_DIR);
    }

done:
    for (size_t i = 0; i < cur_len; i++) if (cur[i].owned) free(cur[i].t.bytes);
    free(cur);
    free(rem);
    return escapes;
}

// Link-group consistency tracker (A38, X15)
typedef struct {
    bool is_wide;
    uint64_t seg;
    uint64_t val;
    const uint8_t *content;
    size_t content_len;
    bool consistent;
    char *first_path;
} daqr_lg_entry_t;

typedef struct {
    daqr_lg_entry_t *items;
    size_t count, cap;
} daqr_lg_table_t;

static daqr_lg_entry_t *daqr_lg_find(daqr_lg_table_t *t, bool is_wide, uint64_t seg, uint64_t val) {
    for (size_t i = 0; i < t->count; i++) {
        if (t->items[i].is_wide == is_wide && t->items[i].val == val &&
            (is_wide || t->items[i].seg == seg)) return &t->items[i];
    }
    return NULL;
}

static void daqr_lg_collect(const daqr_node_t *n, daqr_lg_table_t *t) {
    if (n->kind == DAQR_NODE_DIR) {
        for (size_t i = 0; i < n->u.dir.count; i++) daqr_lg_collect(n->u.dir.children[i].node, t);
    } else if (n->kind == DAQR_NODE_FILE && n->u.file.has_link_group) {
        daqr_lg_entry_t *e = daqr_lg_find(t, n->u.file.link_group_is_wide, n->u.file.link_group_seg, n->u.file.link_group_val);
        if (!e) {
            if (t->count == t->cap) {
                size_t nc = t->cap ? t->cap * 2 : 16;
                daqr_lg_entry_t *ni = (daqr_lg_entry_t *)daqr_realloc_array(t->items, nc, sizeof(daqr_lg_entry_t));
                if (!ni) return;
                t->items = ni; t->cap = nc;
            }
            e = &t->items[t->count++];
            *e = (daqr_lg_entry_t){0};
            e->is_wide = n->u.file.link_group_is_wide;
            e->seg = n->u.file.link_group_seg;
            e->val = n->u.file.link_group_val;
            e->content = n->u.file.content.data;
            e->content_len = n->u.file.content.len;
            e->consistent = true;
        } else if (e->consistent) {
            if (e->content_len != n->u.file.content.len ||
                (e->content_len > 0 && memcmp(e->content, n->u.file.content.data, e->content_len) != 0)) {
                e->consistent = false;
            }
        }
    }
}

static void daqr_lg_free(daqr_lg_table_t *t) {
    for (size_t i = 0; i < t->count; i++) free(t->items[i].first_path);
    free(t->items);
    *t = (daqr_lg_table_t){0};
}

// Deferred symlink creation entry (created after all dirs & files so no link can redirect writes, X1)
typedef struct {
    char *fs_path;
    uint8_t *disp_path;
    size_t disp_len;
    const daqr_node_t *node;
    bool target_is_dir;
} daqr_deferred_link_t;

typedef struct {
    const daqr_archive_t *arc;
    const daqr_options_t *opts;
    daqr_lg_table_t lgs;
    daqr_deferred_link_t *links;
    size_t link_count, link_cap;
    daqr_text_t *comp_stack;
    size_t comp_cap;
} daqr_extract_ctx_t;

#ifdef _WIN32
static bool daqr_win_name_valid(const daqr_text_t *name) {
    if (name->encoding != DAQR_TEXT_WTF8 || name->len == 0) return false;
    for (size_t i = 0; i < name->len; i++) {
        uint8_t c = name->bytes[i];
        if (c < 0x20 || c == '<' || c == '>' || c == ':' || c == '"' || c == '/' || c == '\\' || c == '|' || c == '?' || c == '*')
            return false;
    }
    uint8_t last = name->bytes[name->len - 1];
    if (last == '.' || last == ' ') return false;
    // Check reserved device names (CON, PRN, AUX, NUL, COM1..9, LPT1..9)
    size_t stem = 0;
    while (stem < name->len && name->bytes[stem] != '.') stem++;
    if (stem == 3 || stem == 4) {
        char up[5] = {0};
        for (size_t i = 0; i < stem; i++) up[i] = (char)toupper((unsigned char)name->bytes[i]);
        if (stem == 3 && (!strcmp(up, "CON") || !strcmp(up, "PRN") || !strcmp(up, "AUX") || !strcmp(up, "NUL"))) return false;
        if (stem == 4 && (!strncmp(up, "COM", 3) || !strncmp(up, "LPT", 3)) && up[3] >= '1' && up[3] <= '9') return false;
    }
    return true;
}
#endif

static bool daqr_fork_platform_name(const daqr_node_t *node, const daqr_cbor_t *fn,
                                    char **out_name, size_t *out_len) {
    const uint8_t *nb = NULL; size_t nlen = 0;
    if (fn->kind == DAQR_CBOR_TSTR || fn->kind == DAQR_CBOR_BSTR) {
        nb = fn->v.bytes.data; nlen = fn->v.bytes.len;
    } else if (fn->kind == DAQR_CBOR_TAG && fn->v.tag.tag == 273) {
        nb = fn->v.tag.item->v.bytes.data; nlen = fn->v.tag.item->v.bytes.len;
    }
    if (!nb || nlen == 0) return false;
#if defined(_WIN32)
    if (node->kind == DAQR_NODE_LINK || fn->kind == DAQR_CBOR_BSTR) return false;
    char *s = (char *)daqr_malloc(nlen + 1);
    if (!s) return false;
    memcpy(s, nb, nlen); s[nlen] = 0;
    *out_name = s; *out_len = nlen;
    return true;
#elif defined(__APPLE__)
    if (memchr(nb, 0, nlen) != NULL) return false;
    if (nlen == 12 && memcmp(nb, "AFP_Resource", 12) == 0) {
        if (node->kind != DAQR_NODE_FILE) return false;
        char *s = (char *)daqr_malloc(23);
        if (!s) return false;
        memcpy(s, "com.apple.ResourceFork", 23);
        *out_name = s; *out_len = 22;
        return true;
    }
    if (nlen == 22 && memcmp(nb, "com.apple.ResourceFork", 22) == 0) return false;
    char *s = (char *)daqr_malloc(nlen + 1);
    if (!s) return false;
    memcpy(s, nb, nlen); s[nlen] = 0;
    *out_name = s; *out_len = nlen;
    return true;
#elif defined(__linux__)
    (void)node;
    if (memchr(nb, 0, nlen) != NULL) return false;
    if (!(nlen > 5 && memcmp(nb, "user.", 5) == 0)) return false;
    char *s = (char *)daqr_malloc(nlen + 1);
    if (!s) return false;
    memcpy(s, nb, nlen); s[nlen] = 0;
    *out_name = s; *out_len = nlen;
    return true;
#else
    (void)node; (void)out_name; (void)out_len;
    return false;
#endif
}

static bool daqr_fork_names_collide(const char *a, size_t alen, const char *b, size_t blen) {
    if (alen != blen) return false;
#ifdef _WIN32
    for (size_t i = 0; i < alen; i++) {
        if (tolower((unsigned char)a[i]) != tolower((unsigned char)b[i])) return false;
    }
    return true;
#else
    return memcmp(a, b, alen) == 0;
#endif
}

static void daqr_write_forks(const daqr_options_t *opts, const char *fs_path,
                             const uint8_t *disp_path, size_t disp_len,
                             const daqr_node_t *node) {
    (void)disp_path; (void)disp_len;
    if (node->fork_count == 0) return;
    char **written_names = (char **)daqr_calloc(node->fork_count, sizeof(char *));
    size_t *written_lens = (size_t *)daqr_calloc(node->fork_count, sizeof(size_t));
    size_t written_cnt = 0;
    for (size_t i = 0; i < node->fork_count; i++) {
        if (node->forks[i].lost) {
            daqr_warn_path(opts, (const uint8_t *)fs_path, strlen(fs_path), "lost fork (salvaged)");
            continue;
        }
        char *pname = NULL; size_t plen = 0;
        bool valid_name = daqr_fork_platform_name(node, &node->forks[i].name, &pname, &plen);
        bool conflict = false;
        if (valid_name && written_names) {
            for (size_t j = 0; j < written_cnt; j++) {
                if (daqr_fork_names_collide(written_names[j], written_lens[j], pname, plen)) {
                    conflict = true; break;
                }
            }
        }
        if (!valid_name || conflict) {
            free(pname);
            daqr_warn_path(opts, (const uint8_t *)fs_path, strlen(fs_path),
                           conflict ? "fork name conflict" : "fork not written"); // X9
            continue;
        }
        bool ok = false;
#if defined(_WIN32)
        {
            size_t flen = strlen(fs_path);
            char *ads = (char *)daqr_malloc(flen + 1 + plen + 1);
            if (ads) {
                memcpy(ads, fs_path, flen);
                ads[flen] = ':';
                memcpy(ads + flen + 1, pname, plen);
                ads[flen + 1 + plen] = 0;
                wchar_t *wads = daqr_wtf8_to_utf16((const uint8_t *)ads, flen + 1 + plen, NULL);
                free(ads);
                if (wads) {
                    HANDLE h = CreateFileW(wads, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
                    free(wads);
                    if (h != INVALID_HANDLE_VALUE) {
                        DWORD wr = 0;
                        ok = (node->forks[i].content.len == 0 ||
                              (WriteFile(h, node->forks[i].content.data, (DWORD)node->forks[i].content.len, &wr, NULL) &&
                               wr == (DWORD)node->forks[i].content.len));
                        CloseHandle(h);
                    }
                }
            }
        }
#elif defined(__APPLE__)
        ok = (setxattr(fs_path, pname, node->forks[i].content.data, node->forks[i].content.len, 0, XATTR_NOFOLLOW) == 0);
#elif defined(__linux__)
        ok = (lsetxattr(fs_path, pname, node->forks[i].content.data, node->forks[i].content.len, 0) == 0);
#endif
        if (!ok) {
            free(pname);
            daqr_warn_path(opts, (const uint8_t *)fs_path, strlen(fs_path), "fork not written"); // X9
        } else if (written_names) {
            written_names[written_cnt] = pname;
            written_lens[written_cnt] = plen;
            written_cnt++;
        } else {
            free(pname);
        }
    }
    for (size_t j = 0; j < written_cnt; j++) free(written_names[j]);
    free(written_names);
    free(written_lens);
}

static void daqr_apply_mtime_and_mode(const daqr_options_t *opts, const char *fs_path, const daqr_node_t *node) {
    if (!node->extra || node->kind == DAQR_NODE_LINK) return;
#ifndef _WIN32
    // Apply mtime (-3) if present as a simple integer or tagged instant
    const daqr_cbor_t *mt = daqr_cbor_map_get_int(node->extra, -3);
    if (mt) {
        int64_t sec = 0; long nsec = 0; bool have = false;
        int64_t iv = 0;
        if (daqr_cbor_as_i64(mt, &iv)) { sec = iv; nsec = 0; have = true; }
        else if (mt->kind == DAQR_CBOR_TAG && daqr_cbor_as_i64(mt->v.tag.item, &iv)) {
            if (mt->v.tag.tag == 121) { sec = iv * 2; nsec = 0; have = true; }
            else if (mt->v.tag.tag == 122) { sec = iv / 100; nsec = (long)((iv % 100) * 10000000); have = true; }
            else if (mt->v.tag.tag == 123) { sec = iv / 1000; nsec = (long)((iv % 1000) * 1000000); have = true; }
            else if (mt->v.tag.tag == 124) { sec = iv / 1000000; nsec = (long)((iv % 1000000) * 1000); have = true; }
            else if (mt->v.tag.tag == 125) { sec = iv / 10000000; nsec = (long)((iv % 10000000) * 100); have = true; }
            else if (mt->v.tag.tag == 126) { sec = iv / 1000000000; nsec = (long)(iv % 1000000000); have = true; }
            if (have && nsec < 0) { sec--; nsec += 1000000000; }
        }
        if (have) {
            struct timespec ts[2];
            ts[0].tv_sec = sec; ts[0].tv_nsec = nsec;
            ts[1].tv_sec = sec; ts[1].tv_nsec = nsec;
            (void)utimensat(AT_FDCWD, fs_path, ts, AT_SYMLINK_NOFOLLOW);
        }
    }
    if (opts && opts->preserve_permissions) {
        const daqr_cbor_t *um = daqr_cbor_map_get_int(node->extra, -70);
        if (um && um->kind == DAQR_CBOR_UINT) {
            // Strip setuid/setgid unless explicitly running as root
            mode_t mode = (mode_t)(um->v.u & 0777u);
            (void)chmod(fs_path, mode);
        }
    }
#else
    (void)opts; (void)fs_path; (void)node;
#endif
}

static bool daqr_mkdir_p(const char *path) {
    if (!path || !path[0]) return true;
#ifdef _WIN32
    wchar_t *w = daqr_wtf8_to_utf16((const uint8_t *)path, strlen(path), NULL);
    if (!w) return false;
    bool ok = (CreateDirectoryW(w, NULL) != 0 || GetLastError() == ERROR_ALREADY_EXISTS);
    free(w);
    return ok;
#else
    if (mkdir(path, 0777) == 0 || errno == EEXIST) return true;
    size_t len = strlen(path);
    char *tmp = (char *)daqr_malloc(len + 1);
    if (!tmp) return false;
    memcpy(tmp, path, len + 1);
    for (size_t i = 1; i < len; i++) {
        if (tmp[i] == '/') {
            tmp[i] = 0;
            (void)mkdir(tmp, 0777);
            tmp[i] = '/';
        }
    }
    bool ok = (mkdir(tmp, 0777) == 0 || errno == EEXIST);
    free(tmp);
    return ok;
#endif
}

static daqr_error_t daqr_extract_dir_rec(daqr_extract_ctx_t *ec, const daqr_node_t *dir,
                                         const char *fs_dir, const uint8_t *disp_dir, size_t disp_dir_len,
                                         size_t depth) {
    for (size_t i = 0; i < dir->u.dir.count; i++) {
        const daqr_text_t *name = &dir->u.dir.children[i].name;
        const daqr_node_t *child = dir->u.dir.children[i].node;

        // Build display path (for diagnostics)
        size_t dlen = (disp_dir_len ? disp_dir_len + 1 : 0) + name->len;
        uint8_t *dpath = (uint8_t *)daqr_malloc(dlen + 1);
        if (!dpath) return DAQR_ERROR_OOM;
        if (disp_dir_len) { memcpy(dpath, disp_dir, disp_dir_len); dpath[disp_dir_len] = '/'; memcpy(dpath + disp_dir_len + 1, name->bytes, name->len); }
        else memcpy(dpath, name->bytes, name->len);
        dpath[dlen] = 0;

        size_t fs_dir_len = strlen(fs_dir);
        size_t flen = fs_dir_len + 1 + name->len;
        char *fpath = (char *)daqr_malloc(flen + 1);
        if (!fpath) { free(dpath); return DAQR_ERROR_OOM; }
        memcpy(fpath, fs_dir, fs_dir_len);
#ifdef _WIN32
        fpath[fs_dir_len] = '\\';
#else
        fpath[fs_dir_len] = '/';
#endif
        memcpy(fpath + fs_dir_len + 1, name->bytes, name->len);
        fpath[flen] = 0;

#ifdef _WIN32
        if (!daqr_win_name_valid(name)) {
            daqr_warn_path(ec->opts, (const uint8_t *)fpath, flen, "cannot represent name on Windows");
            free(fpath); free(dpath);
            continue;
        }
#endif

        if (child->kind == DAQR_NODE_FIFO || child->kind == DAQR_NODE_CHARDEV || child->kind == DAQR_NODE_BLOCKDEV) {
            daqr_warn_path(ec->opts, (const uint8_t *)fpath, flen, "special node skipped"); // X16
            free(fpath); free(dpath); continue;
        }
        if (child->kind == DAQR_NODE_UNKNOWN) {
            daqr_warn_path(ec->opts, (const uint8_t *)fpath, flen, "unknown node skipped"); // X17
            free(fpath); free(dpath); continue;
        }
        if (child->kind == DAQR_NODE_LINK) {
            bool is_dir = false;
            bool esc = daqr_link_escapes_archive(ec->arc->root, ec->comp_stack, depth, &child->u.link.target, &is_dir);
            if (esc && !(ec->opts && ec->opts->allow_escaping_links)) {
                daqr_warn_path(ec->opts, (const uint8_t *)fpath, flen, "escaping symbolic link skipped"); // X10, X18
                free(fpath); free(dpath); continue;
            }
            // Defer symlink creation until after all regular files/dirs (X1)
            if (ec->link_count == ec->link_cap) {
                size_t nc = ec->link_cap ? ec->link_cap * 2 : 16;
                daqr_deferred_link_t *nl = (daqr_deferred_link_t *)daqr_realloc_array(ec->links, nc, sizeof(daqr_deferred_link_t));
                if (!nl) { free(fpath); free(dpath); return DAQR_ERROR_OOM; }
                ec->links = nl; ec->link_cap = nc;
            }
            ec->links[ec->link_count].fs_path = fpath;
            ec->links[ec->link_count].disp_path = dpath;
            ec->links[ec->link_count].disp_len = dlen;
            ec->links[ec->link_count].node = child;
            ec->links[ec->link_count].target_is_dir = is_dir;
            ec->link_count++;
            continue;
        }
        if (child->kind == DAQR_NODE_DIR) {
#ifdef _WIN32
            wchar_t *wp = daqr_wtf8_to_utf16((const uint8_t *)fpath, flen, NULL);
            bool ok = wp && (CreateDirectoryW(wp, NULL) != 0);
            free(wp);
            if (!ok) { daqr_warn_path(ec->opts, (const uint8_t *)fpath, flen, "directory creation conflict or error"); free(fpath); free(dpath); continue; }
#else
            if (mkdir(fpath, 0777) != 0) {
                // X4: do not write through an existing file/link
                struct stat st;
                if (errno != EEXIST || lstat(fpath, &st) != 0 || !S_ISDIR(st.st_mode)) {
                    daqr_warn_path(ec->opts, (const uint8_t *)fpath, flen, "directory conflict or error");
                    free(fpath); free(dpath); continue;
                }
            }
#endif
            if (depth == ec->comp_cap) {
                size_t nc = ec->comp_cap ? ec->comp_cap * 2 : 32;
                daqr_text_t *ns = (daqr_text_t *)daqr_realloc_array(ec->comp_stack, nc, sizeof(daqr_text_t));
                if (!ns) { free(fpath); free(dpath); return DAQR_ERROR_OOM; }
                ec->comp_stack = ns; ec->comp_cap = nc;
            }
            ec->comp_stack[depth] = *name;
            daqr_error_t de = daqr_extract_dir_rec(ec, child, fpath, dpath, dlen, depth + 1);
            daqr_write_forks(ec->opts, fpath, dpath, dlen, child);
            daqr_apply_mtime_and_mode(ec->opts, fpath, child);
            free(fpath); free(dpath);
            if (de != DAQR_OK) return de;
            continue;
        }
        if (child->kind == DAQR_NODE_FILE) {
            // X15: check consistent link group for hard link
            daqr_lg_entry_t *lg = NULL;
            if (child->u.file.has_link_group) {
                lg = daqr_lg_find(&ec->lgs, child->u.file.link_group_is_wide,
                                  child->u.file.link_group_seg, child->u.file.link_group_val);
                if (lg && !lg->consistent) lg = NULL;
            }
            bool linked = false;
            if (lg && lg->first_path) {
#ifdef _WIN32
                wchar_t *wdst = daqr_wtf8_to_utf16((const uint8_t *)fpath, flen, NULL);
                wchar_t *wsrc = daqr_wtf8_to_utf16((const uint8_t *)lg->first_path, strlen(lg->first_path), NULL);
                if (wdst && wsrc && CreateHardLinkW(wdst, wsrc, NULL)) linked = true;
                free(wdst); free(wsrc);
#else
                if (link(lg->first_path, fpath) == 0) linked = true;
#endif
            }
            if (!linked) {
                bool wrote = false;
#ifdef _WIN32
                wchar_t *wp = daqr_wtf8_to_utf16((const uint8_t *)fpath, flen, NULL);
                if (wp) {
                    DWORD disp = (ec->opts && ec->opts->overwrite) ? CREATE_ALWAYS : CREATE_NEW;
                    HANDLE h = CreateFileW(wp, GENERIC_WRITE, 0, NULL, disp, FILE_ATTRIBUTE_NORMAL, NULL);
                    free(wp);
                    if (h != INVALID_HANDLE_VALUE) {
                        DWORD wr = 0;
                        wrote = (child->u.file.content.len == 0 ||
                                 (WriteFile(h, child->u.file.content.data, (DWORD)child->u.file.content.len, &wr, NULL) &&
                                  wr == (DWORD)child->u.file.content.len));
                        CloseHandle(h);
                    }
                }
#else
                int flags = O_WRONLY | O_CREAT | O_NOFOLLOW | ((ec->opts && ec->opts->overwrite) ? O_TRUNC : O_EXCL);
                int fd = open(fpath, flags, 0666);
                if (fd >= 0) {
                    size_t off = 0;
                    wrote = true;
                    while (off < child->u.file.content.len) {
                        ptrdiff_t nw = write(fd, child->u.file.content.data + off, child->u.file.content.len - off);
                        if (nw < 0) { if (errno == EINTR) continue; wrote = false; break; }
                        off += (size_t)nw;
                    }
                    close(fd);
                }
#endif
                if (!wrote) {
                    daqr_warn_path(ec->opts, (const uint8_t *)fpath, flen, "file creation conflict or I/O error");
                    free(fpath); free(dpath); continue;
                }
                if (lg && !lg->first_path) {
                    lg->first_path = (char *)daqr_malloc(flen + 1);
                    if (lg->first_path) memcpy(lg->first_path, fpath, flen + 1);
                }
                daqr_write_forks(ec->opts, fpath, dpath, dlen, child);
                daqr_apply_mtime_and_mode(ec->opts, fpath, child);
            }
            free(fpath); free(dpath);
        }
    }
    return DAQR_OK;
}

daqr_error_t daqr_extract(const daqr_archive_t *arc, const char *dest_dir,
                          const char *single_file_name, const daqr_options_t *opts) {
    DAQR_ENSURE(arc != NULL && arc->root != NULL, DAQR_ERROR_MISUSE);

    if (arc->root->kind == DAQR_NODE_FILE) {
        // Single-file archive
        const char *out_path = single_file_name ? single_file_name : "output";
        if (strcmp(out_path, "-") == 0) {
#ifdef _WIN32
            (void)_setmode(_fileno(stdout), _O_BINARY);
#endif
            if (arc->root->u.file.content.len > 0) {
                if (fwrite(arc->root->u.file.content.data, 1, arc->root->u.file.content.len, stdout) != arc->root->u.file.content.len)
                    return DAQR_ERROR_IO;
            }
            return DAQR_OK;
        }
        char *full = NULL;
        const char *target = out_path;
        if (dest_dir && dest_dir[0] && strcmp(dest_dir, ".") != 0) {
            if (!daqr_mkdir_p(dest_dir)) return DAQR_ERROR_IO;
            size_t n = strlen(dest_dir) + 1 + strlen(out_path) + 1;
            full = (char *)daqr_malloc(n);
            if (!full) return DAQR_ERROR_OOM;
#ifdef _WIN32
            snprintf(full, n, "%s\\%s", dest_dir, out_path);
#else
            snprintf(full, n, "%s/%s", dest_dir, out_path);
#endif
            target = full;
        }
        FILE *f = daqr_fopen_utf8(target, "wb");
        free(full);
        if (!f) return DAQR_ERROR_IO;
        if (arc->root->u.file.content.len > 0 &&
            fwrite(arc->root->u.file.content.data, 1, arc->root->u.file.content.len, f) != arc->root->u.file.content.len) {
            fclose(f); return DAQR_ERROR_IO;
        }
        fclose(f);
        return DAQR_OK;
    }

    const char *root_dir = (dest_dir && dest_dir[0]) ? dest_dir : ".";
    if (!daqr_mkdir_p(root_dir)) return DAQR_ERROR_IO;

    daqr_extract_ctx_t ec = {0};
    ec.arc = arc;
    ec.opts = opts;
    daqr_lg_collect(arc->root, &ec.lgs);

    daqr_error_t err = daqr_extract_dir_rec(&ec, arc->root, root_dir, NULL, 0, 0);

    // Second pass: create deferred symlinks (X1, X10..X14)
    if (err == DAQR_OK) {
        for (size_t i = 0; i < ec.link_count; i++) {
            daqr_deferred_link_t *dl = &ec.links[i];
            const daqr_text_t *tgt = &dl->node->u.link.target;
            bool ok = false;
#ifdef _WIN32
            if (tgt->encoding == DAQR_TEXT_WTF8) {
                // X11: replace '/' with '\'
                uint8_t *tbuf = (uint8_t *)daqr_malloc(tgt->len + 1);
                if (tbuf) {
                    for (size_t k = 0; k < tgt->len; k++) tbuf[k] = (tgt->bytes[k] == '/') ? '\\' : tgt->bytes[k];
                    tbuf[tgt->len] = 0;
                    wchar_t *wsrc = daqr_wtf8_to_utf16((const uint8_t *)dl->fs_path, strlen(dl->fs_path), NULL);
                    wchar_t *wtgt = daqr_wtf8_to_utf16(tbuf, tgt->len, NULL);
                    free(tbuf);
                    if (wsrc && wtgt) {
                        bool is_dir = dl->target_is_dir;
                        const daqr_cbor_t *wlt = dl->node->extra ? daqr_cbor_map_get_int(dl->node->extra, -60) : NULL;
                        if (wlt && wlt->kind == DAQR_CBOR_UINT) is_dir = (wlt->v.u != 0); // X12
                        DWORD flags = (is_dir ? SYMBOLIC_LINK_FLAG_DIRECTORY : 0) | 0x2u; // ALLOW_UNPRIVILEGED_CREATE
                        ok = (CreateSymbolicLinkW(wsrc, wtgt, flags) != 0);
                    }
                    free(wsrc); free(wtgt);
                }
            }
#else
            char *tbuf = (char *)daqr_malloc(tgt->len + 1);
            if (tbuf) {
                memcpy(tbuf, tgt->bytes, tgt->len);
                tbuf[tgt->len] = 0;
                ok = (symlink(tbuf, dl->fs_path) == 0);
                free(tbuf);
            }
#endif
            if (!ok) {
                daqr_warn_path(opts, (const uint8_t *)dl->fs_path, strlen(dl->fs_path), "symbolic link could not be created"); // X13
            } else {
                daqr_write_forks(opts, dl->fs_path, dl->disp_path, dl->disp_len, dl->node);
            }
        }
    }

    daqr_write_forks(opts, root_dir, (const uint8_t *)"", 0, arc->root);
    daqr_apply_mtime_and_mode(opts, root_dir, arc->root);

    for (size_t i = 0; i < ec.link_count; i++) {
        free(ec.links[i].fs_path);
        free(ec.links[i].disp_path);
    }
    free(ec.links);
    free(ec.comp_stack);
    daqr_lg_free(&ec.lgs);
    return err;
}

// --- Read a base file or directory from disk (O17..O21) ---
#ifdef _WIN32
// The target of the symbolic link or junction at `path` (O18: read, never followed), its `\`
// each a `/` (the reverse of X11); an empty target where it can't be read.
static daqr_error_t daqr_read_win_link(const char *path, daqr_node_t *link) {
    wchar_t *wpath = daqr_wtf8_to_utf16((const uint8_t *)path, strlen(path), NULL);
    if (!wpath) return DAQR_ERROR_OOM;
    HANDLE h = CreateFileW(wpath, FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL,
                           OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS, NULL);
    free(wpath);
    if (h == INVALID_HANDLE_VALUE) return DAQR_ERROR_IO;
    union { uint8_t b[16 * 1024]; DWORD align; } buf; // MAXIMUM_REPARSE_DATA_BUFFER_SIZE
    DWORD got = 0;
    BOOL ok = DeviceIoControl(h, 0x000900A8 /* FSCTL_GET_REPARSE_POINT */, NULL, 0, buf.b, sizeof(buf.b), &got, NULL);
    CloseHandle(h);
    if (!ok || got < 16) return DAQR_ERROR_IO;
    DWORD tag;
    memcpy(&tag, buf.b, 4);
    // REPARSE_DATA_BUFFER: tag, length, reserved, then the offsets and lengths of the substitute
    // and print names, the flags of a symbolic link, and the names
    size_t names = tag == IO_REPARSE_TAG_SYMLINK ? 20 : tag == IO_REPARSE_TAG_MOUNT_POINT ? 16 : 0;
    if (!names || got < names) return DAQR_ERROR_IO;
    uint16_t f[4];
    memcpy(f, buf.b + 8, sizeof(f));
    size_t off = f[2], len = f[3]; // the print name, else the substitute name
    if (len == 0) { off = f[0]; len = f[1]; }
    if (names + off + len > got || len % 2) return DAQR_ERROR_IO;
    wchar_t *w = (wchar_t *)daqr_calloc(len / 2 + 1, sizeof(wchar_t));
    if (!w) return DAQR_ERROR_OOM;
    memcpy(w, buf.b + names + off, len);
    char *t = daqr_utf16_to_wtf8(w);
    free(w);
    if (!t) return DAQR_ERROR_OOM;
    for (char *c = t; *c; c++) if (*c == '\\') *c = '/';
    link->u.link.target.encoding = DAQR_TEXT_WTF8;
    link->u.link.target.bytes = (uint8_t *)t;
    link->u.link.target.len = strlen(t);
    return DAQR_OK;
}
#endif

static daqr_error_t daqr_read_base_dir_rec(const char *dir_path, daqr_node_t *dir_node) {
#ifdef _WIN32
    size_t dlen = strlen(dir_path);
    char *pat = (char *)daqr_malloc(dlen + 3);
    if (!pat) return DAQR_ERROR_OOM;
    memcpy(pat, dir_path, dlen);
    pat[dlen] = '\\'; pat[dlen + 1] = '*'; pat[dlen + 2] = 0;
    wchar_t *wpat = daqr_wtf8_to_utf16((const uint8_t *)pat, dlen + 2, NULL);
    free(pat);
    if (!wpat) return DAQR_ERROR_OOM;
    WIN32_FIND_DATAW fd;
    HANDLE h = FindFirstFileW(wpat, &fd);
    free(wpat);
    if (h == INVALID_HANDLE_VALUE) return DAQR_ERROR_IO;
    // (anything not read fails the base, never leaves a node out of it unseen)
    daqr_error_t err = DAQR_OK;
    do {
        if ((fd.cFileName[0] == L'.' && fd.cFileName[1] == 0) ||
            (fd.cFileName[0] == L'.' && fd.cFileName[1] == L'.' && fd.cFileName[2] == 0)) continue;
        char *cname = daqr_utf16_to_wtf8(fd.cFileName);
        if (!cname) { err = DAQR_ERROR_OOM; break; }
        size_t nlen = strlen(cname);
        char *full = (char *)daqr_malloc(dlen + 1 + nlen + 1);
        if (!full) { free(cname); err = DAQR_ERROR_OOM; break; }
        memcpy(full, dir_path, dlen);
        full[dlen] = '\\';
        memcpy(full + dlen + 1, cname, nlen + 1);
        daqr_text_t name;
        // (every name of UTF-16 is one of WTF-8; one no entry name can be fails, O20)
        err = daqr_decode_text_field((const uint8_t *)cname, nlen, true, &name);
        free(cname);
        if (err != DAQR_OK) { free(full); if (err != DAQR_ERROR_OOM) err = DAQR_ERROR_IO; break; }
        daqr_node_t *child = NULL;
        if ((fd.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) &&
            (fd.dwReserved0 == IO_REPARSE_TAG_SYMLINK || fd.dwReserved0 == IO_REPARSE_TAG_MOUNT_POINT)) {
            // (other reparse points, e.g. placeholders of cloud files, are files and directories)
            child = daqr_node_new(DAQR_NODE_LINK);
            err = child ? daqr_read_win_link(full, child) : DAQR_ERROR_OOM;
        } else if (fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) {
            child = daqr_node_new(DAQR_NODE_DIR);
            err = child ? daqr_read_base_dir_rec(full, child) : DAQR_ERROR_OOM;
        } else {
            size_t flen = 0;
            uint8_t *fdata = daqr_slurp_file_c(full, &flen);
            child = fdata ? daqr_node_new(DAQR_NODE_FILE) : NULL;
            if (child) { child->u.file.content.data = fdata; child->u.file.content.len = flen; }
            else { free(fdata); err = fdata ? DAQR_ERROR_OOM : DAQR_ERROR_IO; }
        }
        free(full);
        if (err == DAQR_OK) err = daqr_dir_add_child(dir_node, name, child);
        if (err != DAQR_OK) { daqr_node_free(child); daqr_text_free(&name); break; }
    } while (FindNextFileW(h, &fd));
    if (err == DAQR_OK && GetLastError() != ERROR_NO_MORE_FILES) err = DAQR_ERROR_IO;
    FindClose(h);
    return err;
#else
    DIR *d = opendir(dir_path);
    if (!d) return DAQR_ERROR_IO;
    // (anything not read fails the base, never leaves a node out of it unseen)
    daqr_error_t err = DAQR_OK;
    struct dirent *ent;
    for (;;) {
        errno = 0;
        if ((ent = readdir(d)) == NULL) {
            if (errno) err = DAQR_ERROR_IO;
            break;
        }
        if (!strcmp(ent->d_name, ".") || !strcmp(ent->d_name, "..")) continue;
        size_t nlen = strlen(ent->d_name);
        size_t plen = strlen(dir_path) + 1 + nlen + 1;
        char *full = (char *)daqr_malloc(plen);
        if (!full) { err = DAQR_ERROR_OOM; break; }
        snprintf(full, plen, "%s/%s", dir_path, ent->d_name);
        struct stat st;
        if (lstat(full, &st) != 0) { free(full); err = DAQR_ERROR_IO; break; }
        daqr_text_t name = {0};
        if (daqr_validate_utf8_or_wtf8((const uint8_t *)ent->d_name, nlen, true, NULL)) {
            name.encoding = DAQR_TEXT_WTF8;
        } else {
            name.encoding = DAQR_TEXT_RAW;
        }
        name.bytes = (uint8_t *)daqr_malloc(nlen + 1);
        if (!name.bytes) { free(full); err = DAQR_ERROR_OOM; break; }
        memcpy(name.bytes, ent->d_name, nlen + 1);
        name.len = nlen;

        daqr_node_t *child = NULL;
        if (S_ISLNK(st.st_mode)) { // O18: never follow symlinks in base
            child = daqr_node_new(DAQR_NODE_LINK);
            if (!child) err = DAQR_ERROR_OOM;
            for (size_t cap = 256; err == DAQR_OK; cap *= 2) {
                char *lbuf = (char *)daqr_malloc(cap);
                if (!lbuf) { err = DAQR_ERROR_OOM; break; }
                ssize_t ll = readlink(full, lbuf, cap);
                if (ll < 0) { free(lbuf); err = DAQR_ERROR_IO; break; }
                if ((size_t)ll >= cap) { free(lbuf); continue; } // (perhaps cut: again, longer)
                lbuf[ll] = 0;
                child->u.link.target.encoding = daqr_validate_utf8_or_wtf8((uint8_t *)lbuf, (size_t)ll, true, NULL)
                                                ? DAQR_TEXT_WTF8 : DAQR_TEXT_RAW;
                child->u.link.target.bytes = (uint8_t *)lbuf;
                child->u.link.target.len = (size_t)ll;
                break;
            }
        } else if (S_ISDIR(st.st_mode)) {
            child = daqr_node_new(DAQR_NODE_DIR);
            err = child ? daqr_read_base_dir_rec(full, child) : DAQR_ERROR_OOM;
        } else if (S_ISREG(st.st_mode)) {
            size_t flen = 0;
            uint8_t *fdata = daqr_slurp_file_c(full, &flen);
            child = fdata ? daqr_node_new(DAQR_NODE_FILE) : NULL;
            if (child) { child->u.file.content.data = fdata; child->u.file.content.len = flen; }
            else { free(fdata); err = fdata ? DAQR_ERROR_OOM : DAQR_ERROR_IO; }
        } else if (S_ISFIFO(st.st_mode)) { // O19
            child = daqr_node_new(DAQR_NODE_FIFO);
            if (!child) err = DAQR_ERROR_OOM;
        } else if (S_ISCHR(st.st_mode)) {
            child = daqr_node_new(DAQR_NODE_CHARDEV);
            if (!child) err = DAQR_ERROR_OOM;
        } else if (S_ISBLK(st.st_mode)) {
            child = daqr_node_new(DAQR_NODE_BLOCKDEV);
            if (!child) err = DAQR_ERROR_OOM;
        } else {
            err = DAQR_ERROR_IO; // (a socket and the like: no node of an archive value)
        }
        free(full);
        if (err == DAQR_OK) err = daqr_dir_add_child(dir_node, name, child);
        if (err != DAQR_OK) { daqr_node_free(child); daqr_text_free(&name); break; }
    }
    closedir(d);
    return err;
#endif
}

daqr_error_t daqr_read_base_path(const char *path, daqr_archive_t *out) {
    DAQR_ENSURE(path != NULL && out != NULL, DAQR_ERROR_MISUSE);
    *out = (daqr_archive_t){0};
    out->extra.kind = DAQR_CBOR_MAP;
#ifdef _WIN32
    wchar_t *wpath = daqr_wtf8_to_utf16((const uint8_t *)path, strlen(path), NULL);
    if (!wpath) return DAQR_ERROR_OOM;
    DWORD attr = GetFileAttributesW(wpath);
    free(wpath);
    if (attr == INVALID_FILE_ATTRIBUTES) return DAQR_ERROR_IO;
    if (attr & FILE_ATTRIBUTE_DIRECTORY) {
        out->root = daqr_node_new(DAQR_NODE_DIR);
        if (!out->root) return DAQR_ERROR_OOM;
        daqr_error_t e = daqr_read_base_dir_rec(path, out->root);
        if (e != DAQR_OK) daqr_free_archive(out);
        return e;
    }
#else
    struct stat st;
    if (lstat(path, &st) != 0) return DAQR_ERROR_IO;
    if (S_ISDIR(st.st_mode)) {
        out->root = daqr_node_new(DAQR_NODE_DIR);
        if (!out->root) return DAQR_ERROR_OOM;
        daqr_error_t e = daqr_read_base_dir_rec(path, out->root);
        if (e != DAQR_OK) daqr_free_archive(out);
        return e;
    }
    if (!S_ISREG(st.st_mode)) return DAQR_ERROR_IO;
#endif
    size_t flen = 0;
    uint8_t *fdata = daqr_slurp_file_c(path, &flen);
    if (!fdata) return DAQR_ERROR_IO;
    out->root = daqr_node_new(DAQR_NODE_FILE);
    if (!out->root) { free(fdata); return DAQR_ERROR_OOM; }
    out->root->u.file.content.data = fdata;
    out->root->u.file.content.len = flen;
    return DAQR_OK;
}

#endif // DAQR_IMPLEMENTATION

////////////////////////////////////////////////////////////////////////////////
// 9. Standalone CLI (define DAQR_MAIN alongside DAQR_IMPLEMENTATION) //////////
////////////////////////////////////////////////////////////////////////////////

#ifdef DAQR_MAIN

static void daqr_cli_usage(FILE *out) {
    fputs(
        "Usage: daqr [OPTIONS] ARCHIVE [DEST]\n"
        "Decompress an Aqueous (.aqr / .aqo) archive.\n\n"
        "Options:\n"
        "  -d, --decompress             Decompress archive (default)\n"
        "  -t, --list                   List archive contents without extracting\n"
        "  -C, --directory DIR          Extract into DIR\n"
        "  -o, --output FILE            Output file for single-file archive ('-' for stdout)\n"
        "  -P, --passphrase             Read passphrase from stdin (first line)\n"
        "  -B, --base PATH              Base directory or file for overlay archive\n"
        "  --dictionary-registry DIR    Directory of known dictionaries (shorthand 0x50)\n"
        "  --module-registry DIR        Directory of known modules (shorthand 0x60)\n"
        "  --allow-escaping-links       Allow extracting symlinks escaping destination\n"
        "  --repair                     Repair damaged archive via mirror/recovery blocks\n"
        "  --salvage                    Salvage readable files from damaged archive\n"
        "  -p, --preserve-permissions   Apply unix-mode permission bits\n"
        "  -f, --force                  Overwrite existing files\n"
        "  -v, --verbose                Verbose output\n"
        "  -q, --quiet                  Suppress warnings\n"
        "  -Z interpret                 Print interpreted archive value as EDN\n"
        "  --base-archive FILE          Take the value of standalone archive FILE as the base\n"
        "  --version                    Print version\n"
        "  -h, --help                   Show this help\n",
        out);
}

static void daqr_cli_list_node(const daqr_node_t *n, const char *prefix) {
    if (n->kind == DAQR_NODE_DIR) {
        for (size_t i = 0; i < n->u.dir.count; i++) {
            const daqr_text_t *nm = &n->u.dir.children[i].name;
            const daqr_node_t *ch = n->u.dir.children[i].node;
            size_t plen = strlen(prefix);
            size_t nlen = (plen ? plen + 1 : 0) + nm->len;
            char *p = (char *)daqr_malloc(nlen + 1);
            if (!p) return;
            if (plen) { memcpy(p, prefix, plen); p[plen] = '/'; memcpy(p + plen + 1, nm->bytes, nm->len); }
            else memcpy(p, nm->bytes, nm->len);
            p[nlen] = 0;
            if (ch->kind == DAQR_NODE_DIR) {
                printf("d %12s ", "-"); daqr_print_escaped_path((uint8_t *)p, nlen, stdout); fputs("/\n", stdout);
                daqr_cli_list_node(ch, p);
            } else if (ch->kind == DAQR_NODE_FILE) {
                printf("f %12zu ", ch->u.file.content.len); daqr_print_escaped_path((uint8_t *)p, nlen, stdout); fputc('\n', stdout);
            } else if (ch->kind == DAQR_NODE_LINK) {
                printf("l %12s ", "-"); daqr_print_escaped_path((uint8_t *)p, nlen, stdout);
                fputs(" -> ", stdout); daqr_print_escaped_path(ch->u.link.target.bytes, ch->u.link.target.len, stdout); fputc('\n', stdout);
            } else {
                printf("s %12s ", "-"); daqr_print_escaped_path((uint8_t *)p, nlen, stdout); fputc('\n', stdout);
            }
            free(p);
        }
    } else if (n->kind == DAQR_NODE_FILE) {
        printf("f %12zu (single file)\n", n->u.file.content.len);
    }
}

static char *daqr_cli_stem(const char *path) {
    const char *base = path;
    for (const char *p = path; *p; p++) {
        if (*p == '/' || *p == '\\') base = p + 1;
    }
    size_t len = strlen(base);
    if (len > 4 && (strcmp(base + len - 4, ".aqr") == 0 || strcmp(base + len - 4, ".aqo") == 0)) {
        len -= 4;
    }
    if (len == 0) { base = "archive"; len = 7; }
    char *s = (char *)daqr_malloc(len + 1);
    if (!s) return NULL;
    memcpy(s, base, len);
    s[len] = 0;
    return s;
}

#ifdef _WIN32
static void daqr_win_get_utf8_args(int *io_argc, char ***io_argv) {
    typedef LPWSTR *(WINAPI *cmd_to_argv_fn)(LPCWSTR, int *);
    HMODULE sh = LoadLibraryA("shell32.dll");
    if (!sh) return;
    union { FARPROC fp; cmd_to_argv_fn fn; } u;
    u.fp = GetProcAddress(sh, "CommandLineToArgvW");
    if (!u.fn) { FreeLibrary(sh); return; }
    int wargc = 0;
    LPWSTR *wargv = u.fn(GetCommandLineW(), &wargc);
    if (!wargv || wargc <= 0) { FreeLibrary(sh); return; }
    char **uargv = (char **)daqr_calloc((size_t)wargc + 1, sizeof(char *));
    if (!uargv) { LocalFree(wargv); FreeLibrary(sh); return; }
    for (int i = 0; i < wargc; i++) {
        uargv[i] = daqr_utf16_to_wtf8(wargv[i]);
        if (!uargv[i]) {
            for (int k = 0; k < i; k++) free(uargv[k]);
            free(uargv); LocalFree(wargv); FreeLibrary(sh);
            return;
        }
    }
    LocalFree(wargv);
    FreeLibrary(sh);
    *io_argc = wargc;
    *io_argv = uargv;
}
#endif

int main(int argc, char **argv) {
#ifdef _WIN32
    daqr_win_get_utf8_args(&argc, &argv);
#endif
    const char *archive_path = NULL;
    const char *dest_arg = NULL;
    const char *dir_opt = NULL;
    const char *out_opt = NULL;
    const char *base_path = NULL;
    const char *base_archive_path = NULL;
    bool list_mode = false;
    bool interpret_mode = false;
    bool read_passphrase = false;

    daqr_options_t opts = {0};
    opts.enable_guard_pages = true;

    for (int i = 1; i < argc; i++) {
        const char *a = argv[i];
        if (!strcmp(a, "-h") || !strcmp(a, "--help")) { daqr_cli_usage(stdout); return 0; }
        if (!strcmp(a, "--version")) { printf("daqr %d\n", DAQR_VERSION); return 0; }
        if (!strcmp(a, "-d") || !strcmp(a, "--decompress")) { continue; }
        if (!strcmp(a, "-t") || !strcmp(a, "--list")) { list_mode = true; continue; }
        if (!strcmp(a, "-P") || !strcmp(a, "--passphrase")) { read_passphrase = true; continue; }
        if (!strcmp(a, "-p") || !strcmp(a, "--preserve-permissions")) { opts.preserve_permissions = true; continue; }
        if (!strcmp(a, "-f") || !strcmp(a, "--force")) { opts.overwrite = true; continue; }
        if (!strcmp(a, "-v") || !strcmp(a, "--verbose")) { opts.verbose = true; continue; }
        if (!strcmp(a, "-q") || !strcmp(a, "--quiet")) { opts.quiet = true; continue; }
        if (!strcmp(a, "--allow-escaping-links")) { opts.allow_escaping_links = true; continue; }
        if (!strcmp(a, "--repair")) { opts.repair_mode = DAQR_MODE_REPAIR; continue; }
        if (!strcmp(a, "--salvage")) { opts.repair_mode = DAQR_MODE_SALVAGE; continue; }
        if ((!strcmp(a, "-C") || !strcmp(a, "--directory")) && i + 1 < argc) { dir_opt = argv[++i]; continue; }
        if ((!strcmp(a, "-o") || !strcmp(a, "--output")) && i + 1 < argc) { out_opt = argv[++i]; continue; }
        if ((!strcmp(a, "-B") || !strcmp(a, "--base")) && i + 1 < argc) { base_path = argv[++i]; continue; }
        if (!strcmp(a, "--base-archive") && i + 1 < argc) { base_archive_path = argv[++i]; continue; }
        if (!strcmp(a, "--dictionary-registry") && i + 1 < argc) { opts.dictionary_registry = argv[++i]; continue; }
        if (!strcmp(a, "--module-registry") && i + 1 < argc) { opts.module_registry = argv[++i]; continue; }
        if (!strcmp(a, "-Z") && i + 1 < argc) {
            const char *z = argv[++i];
            if (!strcmp(z, "interpret")) interpret_mode = true;
            else if (!strcmp(z, "interpret=repaired")) { interpret_mode = true; opts.repair_mode = DAQR_MODE_REPAIR; }
            else if (!strcmp(z, "interpret=salvaged")) { interpret_mode = true; opts.repair_mode = DAQR_MODE_SALVAGE; }
            else if (!strcmp(z, "wasm")) { /* always runs wasm via WAH JIT */ }
            else { fprintf(stderr, "daqr: unsupported -Z option: %s\n", z); return 1; }
            continue;
        }
        if (a[0] == '-' && a[1] != '\0') {
            fprintf(stderr, "daqr: unknown option: %s\n", a);
            return 1;
        }
        if (!archive_path) archive_path = a;
        else if (!dest_arg) dest_arg = a;
        else { fprintf(stderr, "daqr: unexpected argument: %s\n", a); return 1; }
    }

    if (!archive_path) {
        daqr_cli_usage(stderr);
        return 1;
    }

    uint8_t *pw_buf = NULL;
    if (read_passphrase) {
        size_t pw_len = 0, pw_cap = 128;
        pw_buf = (uint8_t *)daqr_malloc(pw_cap);
        if (!pw_buf) return 5;
        int c;
        while ((c = fgetc(stdin)) != EOF && c != '\n') {
            if (pw_len == pw_cap) {
                pw_cap *= 2;
                uint8_t *np = (uint8_t *)realloc(pw_buf, pw_cap);
                if (!np) { free(pw_buf); return 5; }
                pw_buf = np;
            }
            pw_buf[pw_len++] = (uint8_t)c;
        }
        if (pw_len > 0 && pw_buf[pw_len - 1] == '\r') pw_len--;
        opts.passphrase = pw_buf;
        opts.passphrase_len = pw_len;
        opts.has_passphrase = true;
    }

    size_t flen = 0;
    uint8_t *fdata = daqr_slurp_file_c(archive_path, &flen);
    if (!fdata) {
        fprintf(stderr, "daqr: cannot read '%s': %s\n", archive_path, strerror(errno));
        free(pw_buf);
        return 1;
    }

    daqr_archive_t base_arc = {0};
    if (base_path) {
        daqr_error_t be = daqr_read_base_path(base_path, &base_arc);
        if (be != DAQR_OK) {
            fprintf(stderr, "daqr: cannot read base '%s': %s\n", base_path, daqr_strerror(be));
            free(fdata); free(pw_buf);
            return daqr_exit_code(be);
        }
        opts.base = &base_arc;
    } else if (base_archive_path) {
        // the base as the value of a standalone archive: any value, links and extras included,
        // as conformance/tools/check.py --bases gives it
        size_t blen = 0;
        uint8_t *bdata = daqr_slurp_file_c(base_archive_path, &blen);
        daqr_error_t be = bdata ? DAQR_OK : DAQR_ERROR_IO;
        size_t boff = 0, bsize = 0;
        if (be == DAQR_OK) be = daqr_locate_archive(bdata, blen, &boff, &bsize);
        if (be == DAQR_OK) {
            daqr_options_t bopts = opts;
            bopts.base = NULL;
            bopts.has_passphrase = false;
            bopts.repair_mode = DAQR_MODE_NORMAL;
            be = daqr_interpret(bdata + boff, bsize, &bopts, &base_arc);
        }
        free(bdata);
        if (be != DAQR_OK) {
            fprintf(stderr, "daqr: cannot read base archive '%s': %s\n", base_archive_path, daqr_strerror(be));
            free(fdata); free(pw_buf);
            return 1;
        }
        opts.base = &base_arc;
    }

    size_t arc_off = 0, arc_len = 0;
    daqr_error_t err = daqr_locate_archive(fdata, flen, &arc_off, &arc_len);
    if (err != DAQR_OK) {
        if (opts.repair_mode != DAQR_MODE_NORMAL) {
            arc_off = 0;
            arc_len = flen;
        } else {
            fprintf(stderr, "daqr: %s\n", daqr_strerror(err));
            daqr_free_archive(&base_arc); free(fdata); free(pw_buf);
            return daqr_exit_code(err);
        }
    }

    daqr_archive_t arc = {0};
    err = daqr_interpret(fdata + arc_off, arc_len, &opts, &arc);
    free(fdata);
    free(pw_buf);
    daqr_free_archive(&base_arc);
    if (err != DAQR_OK) {
        fprintf(stderr, "daqr: %s\n", daqr_strerror(err));
        return daqr_exit_code(err);
    }

    if (interpret_mode) {
        daqr_print_edn(&arc, stdout);
        daqr_free_archive(&arc);
        return 0;
    }
    if (list_mode) {
        daqr_cli_list_node(arc.root, "");
        daqr_free_archive(&arc);
        return 0;
    }

    char *stem = daqr_cli_stem(archive_path);
    const char *extract_dir = NULL;
    const char *single_name = NULL;
    char *joined_dir = NULL;

    if (arc.root->kind == DAQR_NODE_FILE) {
        // Single-file archive: if dest specified, extract into dest_dir; else CWD
        extract_dir = dest_arg ? dest_arg : dir_opt;
        single_name = out_opt ? out_opt : stem;
    } else {
        // Tree archive: if dest_arg specified, extract under dest_arg;
        // else if -C dir_opt specified, extract under dir_opt/stem; else ./stem
        if (dest_arg) {
            extract_dir = dest_arg;
        } else if (dir_opt) {
            size_t n = strlen(dir_opt) + 1 + strlen(stem) + 1;
            joined_dir = (char *)daqr_malloc(n);
            if (!joined_dir) { free(stem); daqr_free_archive(&arc); return 5; }
#ifdef _WIN32
            snprintf(joined_dir, n, "%s\\%s", dir_opt, stem);
#else
            snprintf(joined_dir, n, "%s/%s", dir_opt, stem);
#endif
            extract_dir = joined_dir;
        } else {
            extract_dir = stem;
        }
    }

    err = daqr_extract(&arc, extract_dir, single_name, &opts);
    free(joined_dir);
    free(stem);
    daqr_free_archive(&arc);
    if (err != DAQR_OK) {
        fprintf(stderr, "daqr: extraction failed: %s\n", daqr_strerror(err));
        return daqr_exit_code(err);
    }
    return 0;
}

#endif // DAQR_MAIN
