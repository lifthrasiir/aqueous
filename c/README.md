# `daqr.h` — Independent C99 Aqueous Decompressor

`daqr.h` is a standalone, single-header C99 decompressor for the Aqueous archive format. It was written independently by Gemini 4 Neon using only the format specifications ([spec/](../spec)) and the conformance suite ([conformance/](../conformance)), without reading the Rust implementation in `crates/` or `codecs/` (a compiled `aqr` binary was used strictly as a black box for round-trip verification). It follows the single-header C99 style and conventions of [WAH](https://github.com/lifthrasiir/wah).

## Building and usage

`daqr.h` depends only on `wah.h` / `wahjit.h` (from [WAH](https://github.com/lifthrasiir/wah)) and `libzstd`. All hashing, cryptography (XXH64, SHA-256, SHA-512/256, HMAC, HKDF, ChaCha20-Poly1305, scrypt, age v1), CBOR parsing, and GF(2<sup>16</sup>) Reed–Solomon decoding are embedded in the header. `wah.h` and `wahjit.h` of WAH version 2691 (public domain) are vendored here, so only `libzstd` has to be installed (found by `pkg-config` if it can, else `-lzstd`).

```
make                     # build the standalone CLI, ./daqr
make WAH=DIR             # with wah.h and wahjit.h of another WAH checkout
```

That is, by hand:

```
cc -std=c99 -O2 -I. daqr-main.c -o daqr -lzstd -lm     # daqr-main.c: daqr.h with DAQR_IMPLEMENTATION and DAQR_MAIN
cl /O2 /std:c11 /I. daqr-main.c /Fe:daqr.exe zstd.lib  # Windows, MSVC (or make under MSYS2)
```

To embed it as a library, include `daqr.h` with `#define DAQR_IMPLEMENTATION` in one translation unit (and optionally `#define DAQR_NO_WAH_IMPLEMENTATION` if `wahjit.h` is already compiled elsewhere). The public API is C++11-compatible.

```
./daqr archive.aqr dest/          # extract under dest/
./daqr archive.aqr                # tree -> ./archive/, single-file -> CWD
./daqr -o - single.aqr            # extract single-file archive to stdout
./daqr -P encrypted.aqr dest/     # read passphrase line from stdin
./daqr -B base/ overlay.aqr dest/ # apply overlay archive onto base/
./daqr --repair damaged.aqr dest/ # repair via mirror/recovery blocks before extracting
./daqr --salvage damaged.aqr dest/# salvage readable files from a damaged archive
./daqr -t archive.aqr             # list entries

```

## What is supported

* **Core format & extensions:** standalone, single-file, multi-segment, and overlay archives (`-B` / `--base`); encrypted archives (age v1 + mirrored headers); shorthand dictionary and module registries (`--dictionary-registry`, `--module-registry`); optional metadata validation; and locating embedded archives (including PE certificate table trimming).

* **WebAssembly execution via WAH JIT:** every recompression module is joined from split form and executed through WAH JIT (`wahjit.h`) with memory/work limits and guard pages.

* **Recovery, repair, and salvage (`spec/recovery.bs`):** damaged encrypted archive decryption, mirror block scanning/restoration, GF(2¹⁶) Cantor-basis Reed–Solomon recovery sets, footer reconstruction, and zero-memory-hole salvaging (`--repair`, `--salvage`, `-Z interpret=repaired`, `-Z interpret=salvaged`).

* **Safe multi-platform extraction (Linux, macOS, Windows):** untrusted-archive bounds and resource limits, path-traversal and escaping-symlink filtering (`--allow-escaping-links`), hardlink groups, forks/xattrs/ADS with platform name-collision reporting, and optional POSIX permission restoration (`-p`).

* **Conformance:** passes `conformance/tools/check.py` (including all 40 repair/salvage cases) and `extract.py`, and runs clean under ASan/UBSan (`make test SAN=1`, below).

## Testing

The [conformance suite](../conformance) is run against the CLI by its own tools (Python 3.14; `PYTHON=` to pick another), each case of `conformance/cases` assembled, interpreted or extracted, and compared; a resource failure is allowed of any case. `JOBS=N` sets their parallelism (all processors by default).

```
make test                # check.py (-Z interpret, repaired and salvaged too, overlays given a base
                         # by --base-archive) and extract.py (with bases on disk, --base), against ./daqr
make check               # check.py alone
make extract             # extract.py alone
make test SAN=1          # the same against ./daqr-san, built with ASan and UBSan (leaks detected too)
```

`conformance/tools/partial.py` needs `--ipc` and `-t --json`, which `daqr` doesn't have.

`make fuzz` runs libFuzzer on `daqr_interpret` (`fuzz.c`), from the archives of the cases up to 256 KiB (made into `fuzz-seeds/`), keeping its corpus in `fuzz-corpus/` and what it finds in `fuzz-crashes/`. It needs an LLVM clang with libFuzzer (`FUZZ_CC=`; Apple's clang has none, Homebrew's `/opt/homebrew/opt/llvm/bin/clang` does):

```
make fuzz FUZZ_CC=/opt/homebrew/opt/llvm/bin/clang FUZZ_MODE=1 FUZZ_TIME=600 FUZZ_JOBS=8
```

`FUZZ_MODE` is 0 to interpret, 1 to repair first, 2 to salvage; `FUZZ_TIME` is in seconds. The harness gives the cases' passphrase and registries, and caps scrypt at log<sub>2</sub> N = 16 (22, as an archive may ask, takes 4 GiB in every worker). `make clean` leaves `fuzz-corpus/` and `fuzz-crashes/`.

Tested on macOS (arm64), Linux (Ubuntu 24.04, aarch64) and Windows (x64, MSVC 2019 and MinGW-w64 gcc).

## Limitations and differences from `aqr`

Compared to the reference Rust `aqr` decompressor, `daqr.h` is intentionally simpler and has several structural limitations:

* **Full-archive in-memory model:** `daqr.h` reads the entire archive into memory and holds all decoded file contents in memory before writing them out, so peak RSS grows to roughly 3.5× the unpacked size. `aqr` streams files to disk, reads blocks on demand, and enforces a configurable memory budget (`-M`).

* **Single-threaded:** all decompression, formula evaluation, and extraction run on a single thread (`aqr` parallelizes across cores with `-T`).

* **In-process Wasm JIT only:** every module runs in-process under WAH JIT. Unlike `aqr`, there is no native codec fast path (`aqr-decompress`) and no OS-level worker process sandbox (`aqr-wasmrt` `sandbox`).

* **No partial access, history, or IPC:** selective path extraction (`PATH`, `--rename`), journal navigation (`--at`, `--history`, `--diff`), `-K`/`--test`, `-I`/`--info`, `-t --json`, and the `--ipc` frontend protocol are not implemented (so `conformance/tools/partial.py` cannot be run against `daqr`).

* **Aqueous decompression only:** does not create or modify archives, and does not unpack foreign formats (`.zip`, `.7z`, `.rar`, `.tar.*`, etc.).

* **Simpler extraction & CLI options:** omits legacy filename encoding guessing (`-E`), Unicode normalization (`--normalize`), `--bad-names` policies, `--mark` (Zone.Identifier / quarantine propagation), `--auto-dir` / `--into`, and interactive terminal passphrase prompts (`-P` reads a line from stdin).

## License

`daqr.h`, like the rest of the Aqueous repository, is dedicated to the public domain; where that is not possible, it is licensed under the MIT No Attribution license (SPDX: MIT-0), [`LICENSE.txt`](../LICENSE.txt). The vendored `wah.h` and `wahjit.h` are WAH's, likewise in the public domain.
