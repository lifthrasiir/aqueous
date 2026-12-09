# aqr-wim

WIM files (Windows install and recovery images) taken apart into their resources' data, so that
the data, which compresses far better together than in chunks of 32 KiB, is recompressed in turn
by aqr-compress. The LZX chunks of each resource are rebuilt bit for bit by aqr-lzx's module
`lzx-recons` (XPRESS chunks by aqr-xpress's `xpress-recons`), resources of no compression are as
they are, the rest (header, chunk tables, lookup table, XML data) is kept. The formula is
applications of the module and slices, so this crate has no module of its own;
[FORMAT.md](FORMAT.md) tells what it holds, and how it works.

```sh
cargo run --release -p aqr-wim --example aqr-wim-check -- FILE [OFFSET LEN]   # taken apart, evaluated natively, timed
```

```rust
use aqr_wim::formula;
// None where it is no WIM file of LZX, XPRESS or no compression, or no resource is taken apart
let f = formula::encode(&wim, threads).unwrap();
// `f` rebuilds `wim` with aqr-lzx's (or aqr-xpress's) `formula::MODULE`
```

## What is taken

WIM files of LZX or XPRESS (chunks of 32768 bytes) and of no compression, in aqr-compress (at the
start of data). Not taken: LZMS (ESD files, solid LZMS), spanned WIMs (`.swm`).

## Results

The Windows Server 2008 R2 DVD (2026-10-30, 16 threads), every file given back:

| file | taken apart | formula, evaluated natively |
|---|---|---|
| install.wim, 2,809.4 MB (40,124 resources, 38,986 of LZX) | raw 6,857.7 MB, rest 16.8 MB, nothing kept | 32.1 s, 52.7 s |
| boot.wim, 168.6 MB | | 2.1 s, 2.4 s |

Through `aqr` (via aqr-iso, which gives install.wim as a file of its own) the DVD (3.17 GB)
archives to 2,483.1 MB, compressing in 170 s at 22.9 GB of peak commit and extracting in 70 s at
1.72 GB. aqr-lzx's README has what the records cost.

A resource holds one file's data; each resource of no compression is a content of its own to
aqr-compress, and the data of each application of `lzx-recons` (up to 32 MiB of resources) one
(files found in it by their bytes). Resources of no compression one right after another were one
content until 2026-12-09: a WIM of no compression that 7-Zip made of boot.wim's two images (493.4
MB, 5,926 resources) was scanned as one 493 MB content, on one thread. Each a content of its own
(`aqr --stats`, 16 threads): 117.14 -> 116.07 MB, compressing in 59-74 s -> 16-25 s at a heap peak
of 1.64 -> 0.64 GB; extracting in about 2 s either way, at a heap peak of 400 -> 467 MB (the
archive's streams of zstd longer). Windows 11's servicing `.mumx.esd` (126.5 MB, of no compression,
its resources compressed already): 109.99 MB either way.

The same files as a tree (7-Zip's extraction of boot.wim's two images, 20,817 files) archive to
111.23 MB, 4.8% less than the WIM of no compression: the names (kinds, order) the WIM's metadata
would give are worth that at most. boot.wim itself (LZX) archives to 132.19 MB, of which the LZX
records are 13.0 MB (they hardly compress) and `wim/rest` 1.7 MB.

XPRESS (2026-12-09): no XPRESS WIM came with the DVD; boot.wim's first image exported by Windows
to a WIM of XPRESS (wimgapi's `WIMExportImage`, which needs no administrator, unlike capturing),
166.4 MB, 5,294 resources, all taken (`aqr-wim-check`: raw 433.5 MB, records 2.35 MB, 1.4% of the
file; split in 6.0 s, evaluated in 2.0 s natively). Through `aqr --stats` (16 threads): 166.38 ->
111.52 MB (-33.0%), compressing in 1.8 -> 18.7 s at a heap peak of 232 -> 807 MB, extracting in
0.4-0.6 -> 2.9-4.0 s at 185 -> 696-726 MB, as boot.wim of LZX does (4.5 s, 742 MB): the file was
stored before. Windows 11's `System32\DrtmAuthTxt.wim` (24.9 KB of XPRESS, one resource of
chunks, its metadata) archives to 26.3 KB rather than 13.6 KB alone: the module's block (12.8 KB)
outweighs it, as any module does a file so small archived alone.

## Tests

`cargo rt -p aqr-wim`:

- WIM files made of aqr-lzx's fixture chunks (a resource once and twice, one of no compression,
  the lookup table and XML data), taken apart and given back; resources of no compression one
  right after another each a slice (a content) of their own.
- `tests/data/xpress.wim` (47 KB), a WIM of XPRESS that Windows made of a WIM of no compression of
  7-Zip's (`WIMExportImage`; the files: this crate's sources, a chunk of them and 20,000 random
  bytes, a stored chunk, and 17 bytes), taken apart and given back, cut short or changed.
- A chunk table off by one (kept), LZX chunks claimed as XPRESS (kept), files cut short or changed.

## Left

- **LZMS.** WIMs of LZMS (ESD files, solid LZMS) are not taken.
- **Derived tables.** The lookup table's SHA-1s and the chunk tables are kept, not derived from the
  data.
- **Names.** The images' metadata is not read: aqr-compress finds the files by their bytes in
  the contents (a resource of no compression, an application's data of many), in the file's
  order. Worth 4.8% at most on boot.wim's images (Results). Each resource of chunks a content of
  its own wants aqr-compress to take several streams of data not made yet in one application
  (it takes one, whole: FORMAT.md).
- **Spanned WIMs** (`.swm`).
- **Compressing memory.** Compressing the DVD peaks at 22.9 GB of commit.
