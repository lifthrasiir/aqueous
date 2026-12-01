# 💧 Aqueous

Aqueous is an archive format and an archiver, `aqr`, built around lossless recompression.
Most files people keep are already compressed, by encoders far weaker than what a modern
machine can afford: JPEG's and MP3's Huffman codes, deflate in PNG, ZIP, PDF and gzip, LZ4 and
Snappy in browser profiles and databases. Aqueous undoes that compression, codes the contents
with stronger models, and rebuilds the original files bit for bit on extraction.

- **Recompressors** for a long and growing list of formats, each in its own crate under
  `codecs/` with a `FORMAT.md` describing what it stores. To name some: images (PNG, JPEG, GIF,
  PSD, Clip Studio Paint, BMP and PNM, BCn textures in DDS), audio and video (MP3, FLAC, Ogg
  Vorbis, WAV and AIFF, FMOD sound banks, ProRes, Matroska and WebM), documents and data (PDF,
  SQLite, HDF5, FITS, CSV and JSON Lines, plain text, FASTA, Wavefront OBJ, gettext catalogs,
  GGUF models),
  archives and images of discs (ZIP, 7z, RAR, tar, ar and cpio, ISO 9660 and UDF, CAB and CHM,
  LHA, ALZ and EGG, Electron's asar, git packs), the compressors found in and around them
  (deflate in gzip and zlib, LZMA and xz, bzip2, LZ4, Snappy, LZO, LZFSE, LZX, PPMd), and
  executables (PE, Mach-O, .NET, WebAssembly).
- **Self-describing archives.** A file's content is a *formula*, a small stack-machine program
  over stored blocks, which applies WebAssembly modules to undo what the compressor did. A
  decompressor needs no knowledge of the formats inside; known modules run natively, unknown
  ones in a sandbox.
- **Random access.** A file is extracted by reading little more than its own blocks, which the
  formula indexes. Archives can be extended by appending, and overlay archives describe a tree
  as changes to another.

The format is specified in [`spec/index.bs`](spec/index.bs), with recovery from damage in
[`spec/recovery.bs`](spec/recovery.bs), the metadata a decompressor may ignore in
[`spec/optional-metadata.bs`](spec/optional-metadata.bs) and shorthand blocks in
[`spec/shorthand.bs`](spec/shorthand.bs) (Editor's Drafts, not yet fixed). Aqueous is dedicated to the public domain, or under MIT-0 where that is not possible
([`LICENSE.txt`](LICENSE.txt)); see [`CREDITS.md`](CREDITS.md) for the projects its ideas
come from.

## Sneak peek

Matt Mahoney's 10 GB benchmark (79,431 files, 10.00 GB), on an Apple M4 (10 cores), all on
2026-11-22: `aqr` at commit `bd35f1a`, `-1` and `-0` the faster of two runs:

| method | size | compression | decompression |
|---|---|---|---|
| `tar \| zstd -3 -T10` | 4.683 GB | 39.7 s | 6.2 s |
| `tar \| zstd -3 -T10 --long=31` | 4.174 GB | 41.5 s | 5.6 s |
| zpaq 7.15 `-m1` | 3.800 GB | 48.2 s (1.3 GB peak) | 78.6 s (0.4 GB peak) |
| zpaq 7.15 `-m2` | 3.485 GB | 206.0 s (8.0 GB peak) | 103.1 s (1.4 GB peak) |
| zpaq 7.15 `-m3` | 3.036 GB | 335.2 s (6.1 GB peak) | 384.4 s (4.3 GB peak) |
| `aqr -9` | 2.322 GB | 363.8 s (27 MB/s, 3.2 GB peak) | 46.0 s (217 MB/s, 2.6 GB peak) |
| **`aqr`** (level `mid`, `-5`) | **2.438 GB** | 153.4 s (65 MB/s, 2.7 GB peak) | 35.8 s (279 MB/s, 2.6 GB peak) |
| `aqr -2` (level `low`) | 2.675 GB | 101.9 s (98 MB/s, 2.8 GB peak) | 12.1 s (826 MB/s, 2.0 GB peak) |
| `aqr -1` (zstd alone) | 3.791 GB | 14.9 s (672 MB/s, 4.2 GB peak) | 3.9 s (2.58 GB/s, 1.7 GB peak) |
| `aqr -0` (uncompressed) | 8.980 GB | 10.9 s\* (915 MB/s, 0.8 GB peak) | 2.6 s (3.91 GB/s, 1.6 GB peak) |

Times are of the whole process (`/usr/bin/time`); decompression is a test that writes nothing
(`aqr -K`, `zstd -t`, `zpaq x -test`); `aqr` and zpaq on all threads, `zstd -t` on one.
`aqr`'s compression includes the round-trip check of every file. (\* I/O bound, not by
compressing: 28 seconds of CPU on 10 cores.) zpaq at the time of `aqr`'s default is
between `-m1` and `-m2`; `-m3` takes about as long as `aqr -9`. Some formats alone, as
`archive / input` against `zstd -3` of the same files:

| format | aqr | zstd -3 |
|---|---|---|
| JPEG | 0.778 ~ 0.794 | 0.913 |
| PNG | 0.802 ~ 0.855 | 0.997 |
| MP3 | 0.852 ~ 0.915 | 0.968 |
| PE executables | 0.295 ~ 0.303 | 0.381 |
| SQLite | 0.210 ~ 0.219 | 0.366 |
| text (enwik9) | 0.233 ~ 0.235 | 0.312 |
| FASTA (hg19) | 0.209 | 0.309 |

Archives include their decoder modules. By format, *x ~ y*: *y* with each file an archive of
its own, its modules and their tables in it; *x* without them, as in an archive of many files
that share them. How they were measured (2026-11-01), and the formats taken or not yet taken,
are in [`docs/file-formats.md`](docs/file-formats.md).

## Building

```sh
cargo build -r -p aqr
target/release/aqr -c -o out.aqr some/directory   # compress
target/release/aqr -K out.aqr                     # test
target/release/aqr -t out.aqr                     # list (-v: blocks, formulas, metadata)
target/release/aqr -t out.aqr a/                  # list what is under a path
target/release/aqr -I out.aqr                     # all it records: blocks, segments
target/release/aqr -I out.aqr a/b.txt             # a path in each segment, its formula in full
target/release/aqr -d out.aqr                     # extract
target/release/aqr -d out.aqr a/b.txt --rename b.txt   # extract a path alone (to b.txt)
```

On Windows, `aqr-win` (`cargo build -r -p aqr-win`, beside `aqr.exe`; `aqr-win --register`)
adds Explorer's verbs and a window of how far the work is: [crates/aqr-win](crates/aqr-win/README.md).
On macOS, `Aqueous.app` (`crates/aqr-mac/bundle.sh`, into `target/dist`) adds Finder's services
and opens `.aqr` files, its progress shown on the files in Finder: [crates/aqr-mac](crates/aqr-mac/README.md).

For binaries to distribute, build with `cargo build --profile dist -p aqr` (into `target/dist`):
fat LTO, a few minutes for 0.3–0.7% fewer instructions than `-r`. The release's Windows binaries
are built with `cargo +NIGHTLY win7 -p aqr -p aqr-win` (NIGHTLY the toolchain of the file
`nightly-toolchain`, with `rust-src`) into `target/x86_64-win7-windows-msvc/dist`: the tier-3
`x86_64-win7-windows-msvc`, std built with it and the C runtime linked statically, so that they
run on Windows 7 on (what newer systems add is looked up as they run).

On Windows x86-64, `aqr.exe` links no WebAssembly runtime: it runs the modules that it has no
native code for (those of earlier releases' archives, `-Z wasm`) by an interpreter it carries,
and `--format sfx` needs the stub and the modules' native blobs. Gather them first with
`python crates/aqr-sfx/pack.py` (Python 3; the nightly toolchain of the file `nightly-toolchain`
with `rust-src`; UPX on the path, or `AQR_UPX`, to pack the stub) into `target/aqr-sfx/`, which
is written into a linked `aqr.exe` by `cargo run -r -p aqr-sfx -F encode,xz --bin aqr-sfx-pack --
--embed target/aqr-sfx AQR.EXE` (`cargo aqr` does it for the binaries it keeps, and runs pack.py
again as the modules change). Without it, `aqr.exe` runs only the modules it knows natively,
and makes no SFX.

The workspace's tests are slow in debug builds; run them with `cargo rt` (`cargo test --profile
release-test`: optimised and incremental). The tests of aqr-flate, aqr-png and aqr-pdf compress
with [flate-zoo](https://crates.io/crates/flate-zoo)'s encoders, which want a C/C++ compiler; with
MSVC, the backends that do not work with it (zlib-ng, zlib-chromium, Go's and a few others) are
left out.

## Disclaimer

This project makes heavy use of LLM-based coding agents. A human set the ideas and the goals;
AI did the implementation and the experiments.
