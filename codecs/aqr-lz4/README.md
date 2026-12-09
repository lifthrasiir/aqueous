# aqr-lz4

LZ4 recompression. An LZ4 stream is rebuilt bit for bit from the data it holds, so the archive
stores the data instead. Its compressor is liblz4 1.10.0's fast compressor, reimplemented to
give the same bytes. LZ4 compresses lightly and hides the data from everything after it.
Once it is undone, zstd compresses the data better, aqr-compress recompresses what the data
holds, and files written again and again (sessions, telemetry pings) share their redundancy
in an archive.

```sh
cargo run --release -p aqr-lz4 --example aqr-lz4-check -- FILE_OR_DIR...   # reproduced, zstd -3 before and after, speed
python3 codecs/aqr-lz4/scripts/gen-fixtures.py                     # tests/data from the reference liblz4
```

```rust
use aqr_lz4::formula::{self, MODULE};
// None where the file is not a container taken, or its stream is not liblz4's
let f = formula::encode(&file, 1).unwrap();
// `f` rebuilds `file` when evaluated with `formula::decode` as the module `MODULE`
```

`FORMAT.md` specifies the module `lz4-recons`, with the compressor in full, and how it works, and
`lz4hc-recons` (§8): liblz4's HC compressor at its optimal levels 10 to 12 (`hc`), blocks one after
another, as Unity's bundles hold them. liblz4 (BSD-2-Clause) was a reference for it, not copied.

```rust
// the params of lz4hc-recons making `blocks` (of `data` cut into pieces of `size`), if a level does
let p = aqr_lz4::formula::hc_params(&data, size, &blocks, &[12]);
```

## What is taken

- **mozlz4**: Firefox's `mozLz40\0` container around one block, made by
  `LZ4_compress_default`. Examples are the session store (`sessionstore-backups/*.jsonlz4`),
  `addonStartup.json.lz4`, `search.json.mozlz4`, bookmark backups and the archived telemetry
  pings (`datareporting/archived/*/*.jsonlz4`).
- **LZ4 frames** with independent blocks at a fast level: `LZ4F_compressFrame` and the `lz4`
  command line by default, and `--fast=N` too.

- **HC blocks at levels 10-12** (`lz4hc-recons`, not wired into a container yet): Unity's bundles
  (liblz4's `LZ4_compress_HC` at level 12 on pieces of 128 KiB).

The following are not reproduced: frames with linked blocks (`lz4 -BD`), frames at HC levels
(`lz4 -3` and above), HC levels 3-9, frames with a dictionary, and the legacy frame. They stay as
they are.

## Results

One Firefox profile on Windows, 2026-10-23 (zstd -3 of the streams against of the data they hold).
The session store, `addonStartup.json.lz4` and 178 telemetry pings over two months were all
`LZ4_compress_default`, all reproduced.

| | files | lz4 → zstd -3 | data → zstd -3 |
|---|---|---|---|
| session store, addons | 3 | 1.43 MB | 1.30 MB (−9.1%) |
| ditto, window 2^27 + long matching | 3 | 1.43 MB | 1.17 MB (−17.8%) |
| telemetry pings, each alone | 178 | 2.10 MB | 1.73 MB (−17.5%) |
| telemetry pings, solid | 178 | 1.075 MB | 0.465 MB (−56.7%) |

The module runs at 650-1150 MB/s of data on an M4, single-threaded (`aqr-lz4-check`), liblz4's
speed class.

Unity's bundles (Steam libraries, 2026-12-09; `lz4hc-recons` checked against their blocks, the
gain measured by archiving each bundle as it is and with its LZ4 blocks stored, which aqr-bundle
takes apart; `aqr` at the default level). The data of a stored bundle is taken apart by aqr-bundle
where its LZ4 blocks hid nodes (textures, FSB banks, `.resS` resources) from it:

| game | bundles | LZ4 blocks | reproduced | as they are | blocks stored |
|---|---|---|---|---|---|
| A Short Hike | 37 (168.4 MB) | 14.07 MB (data 28.76 MB) | 56 of 57 sampled | 165.22 MB | 156.14 MB (−5.5%) |
| Islanders | 8 (112.7 MB) | 12.12 MB (data 53.07 MB) | 409 of 409 | 107.50 MB | 101.40 MB (−5.7%) |

The compressor runs at liblz4's own speed for level 12: 8.6-8.8 MB/s of data on A Short Hike's
blocks (liblz4 1.9.4: 8.7 MB/s), 33 MB/s on Islanders', one thread of a Ryzen 7 9700X. The block
not reproduced is of another liblz4 (1.9.4 gives another block of the same length).

## Tests

- `tests/hc.rs`: `lz4hc-recons` on blocks of liblz4 at levels 10, 11 and 12 (`tests/data/*.lz4hc`:
  records, runs of patterns of one, two and four bytes, noise, pieces under 13 bytes), the level
  found, other params and lengths turned down, round trips.
- `tests/formula.rs`: the fixtures reproduced and turned down as they should be, what
  follows a container, damaged containers and module inputs, and compressor round trips
  around the thresholds of the tables.
- aqr-compress `tests/compress.rs` (`lz4_nested`): a mozlz4 around gzip around FLAC, and a
  mozlz4 found in data.

## Left

- **Wiring `lz4hc-recons`.** Its bin in aqr-modules, a native entry in aqr-native, and aqr-bundle's
  Unity formula making each run of reproduced LZ4 blocks one application (the blocks of LZ4 the
  rest today).
- **Linked blocks and other HC levels.** Frames with linked blocks (`lz4 -BD`), frames at HC levels
  (`lz4 -3` and above), HC levels 3-9 (`LZ4HC_compress_hashChain`), frames with a dictionary and the
  legacy frame stay as they are.
- **Long literal runs.** A sequence of more than 4 MiB of literals (a very high acceleration, or
  incompressible stretches that long) fails, so such a stream is kept as it is; the price of a plan
  of about 8.2 MiB for a block that does not depend on the lengths.
- **Frames in parallel.** A block of 4 KiB or more clears the state, so a frame's blocks could be made
  at once; not done.
