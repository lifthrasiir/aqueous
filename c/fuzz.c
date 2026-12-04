// libFuzzer harness of daqr.h: an archive located and interpreted (`make fuzz`).
//
// DAQR_FUZZ_MODE picks the mode (0 interpreting, 1 repairing first, 2 salvaging); the passphrase
// is that of the conformance cases, and the registries theirs (REGISTRY, from the Makefile).

#define DAQR_IMPLEMENTATION
#include "daqr.h"

#ifndef REGISTRY
#define REGISTRY "../conformance/cases/data/"
#endif

int LLVMFuzzerTestOneInput(const uint8_t *d, size_t n) {
    static int mode = -1;
    if (mode < 0) {
        const char *m = getenv("DAQR_FUZZ_MODE");
        mode = m ? atoi(m) : 0;
    }
    daqr_options_t o = {0};
    o.enable_guard_pages = true;
    o.dictionary_registry = REGISTRY "dictionaries";
    o.module_registry = REGISTRY "modules";
    o.wasm_deadline_us = 3000000;
    o.quiet = true;
    o.repair_mode = (daqr_repair_mode_t)mode;
    // (scrypt at log2 N = 22, as G9 allows, takes 4 GiB in every worker)
    o.max_scrypt_lg_n = 16;
    o.passphrase = (const uint8_t *)"correct horse";
    o.passphrase_len = 13;
    o.has_passphrase = true;
    size_t off = 0, len = 0;
    if (daqr_locate_archive(d, n, &off, &len) != DAQR_OK) return 0;
    daqr_archive_t a = {0};
    if (daqr_interpret(d + off, len, &o, &a) == DAQR_OK) daqr_free_archive(&a);
    return 0;
}
