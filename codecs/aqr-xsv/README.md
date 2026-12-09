# aqr-xsv

Delimited text tables rebuilt bit for bit from their fields, stored column by column, so that
numbers, dates and times (and not only text) compress as columns do. `FORMAT.md` specifies the
module `xsv-recons`, and how it works.

```rust
use aqr_xsv::formula::{self, MODULE};
// None where the file is not a table this crate takes.
let f = formula::encode(&csv, 1 /* threads */).unwrap();
// `f` rebuilds `csv` when evaluated with `formula::decode` as the module `MODULE`.
```

aqr-compress takes a file as a table by its text (`formula::starts`: its first 64 KiB cut into
records of the same number of fields, nine in ten times), before aqr-wrt, and where its formula
is smaller than the file kept raw; a file named as text (`.csv`, `.tsv`, `.log`, ...) is tried
as a table too. Without the default feature `encode`, the crate is the module's code alone
(`module`), which aqr-modules builds into the Wasm module `xsv-recons`.

## What is taken

CSV, TSV, the `;`, `|` and space variants (a space where a column holds numbers), and USV (U+241F
and U+241E, or their ASCII forms), of at least 16 KiB. Numbers (decimal commas and digit groups
too), dates and times are coded as integers, as printed
([`aqr-num`](../../crates/aqr-num)); text fields are left for the archive to compress. Records
that are not of the table (a quote not closed, a zero byte) are kept as they are, so any file
round-trips. Not taken: files where fewer than 9 in 10 records have the same number of fields.

## Results

Measured on 2026-10-28 on an Apple M4, one thread, with `aqr-xsv-bench` (the streams as
zstd -3 compresses them, against the file through zstd -3).

| file | MB | zstd -3 | streams | ratio | encode | decode |
|---|---|---|---|---|---|---|
| cmz `airport-codes.csv` | 8.82 | 3,080,865 | 2,513,334 | 0.816 | 98 MB/s | 733 MB/s |
| 10gb `2011/2011aug*.csv` (GPS logs, 7) | 1.06 | 298,151 | 122,039 | 0.409 | 39–94 MB/s | 584–719 MB/s |
| 10gb `UnicodeData.txt` (perl 5.10) | 1.12 | 172,623 | 156,475 | 0.906 | 153 MB/s | 701 MB/s |
| 10gb `Name.pl` (perl 5.10, TAB) | 0.65 | 127,455 | 120,906 | 0.949 | 479 MB/s | 1,219 MB/s |

Through `aqr` at level mid (10 threads): `airport-codes.csv` alone is 2.74 -> 2.32 MB, and
cmz's 27 test files together 39.32 -> 38.83 MB. The 10gb corpus is 2,630,733,924 ->
2,629,027,404 B (−1.71 MB): of 106 files that start as tables, 85 are coded as tables (and 4
tables inside other files), Unicode tables, CMaps, AFM fonts and the like, and some C sources
of tables of numbers; the rest go to aqr-wrt or are kept as they are; compression 137.9 -> 141.7 s, its peak
footprint 5.79 -> 5.55 GB.

Space between fields (2026-11-14, M4, level mid): the Intel Berkeley Lab's sensor readings
(`data.txt`, 150.91 MB) are 34.15 -> 22.75 MB (22.6% -> 15.1%; xz -9 15.9%), compressed in 0.87
-> 2.05 s. In the 10gb corpus 54 files are taken so (CMaps, `fp.log`, `moduli`, ...), and the
corpus is 2,466,369,171 -> 2,464,730,629 B (compression 173.6 -> 159.9 s, within the noise; its
peak footprint 4.60 -> 4.70 GB); 9 of those files grow, by 185 KB in all, most of it
`iq/digits.txt` (random digits, +151 KB), which the comparison with the file kept raw lets
through.

## Tests

```sh
cargo rt -p aqr-xsv
```

- Unit tests: dialects, records (quotes, CR LF, fields over lines, records kept as they are),
  round trips of edge cases and of every dialect, numbers of several writers, and damaged streams
  (errors, never panics).

## Layout

| File | Contents |
|---|---|
| `src/formula.rs` | The module: formula of a file (columns, numbers, predictors) |
| `src/parse.rs` | Dialect from a sample, records and fields (encoder) |
| `src/table.rs` | Params, stream codes, the table rebuilt (the module's code) |
| `src/module.rs` | The module's entry |
| `examples/bench.rs` | Sizes of the streams, speeds, round trip |

## Left

- **Numbers within text fields.** `"40.07, -74.93"` stays text; a field's template and its
  numbers, as aqr-obj does with lines.
- **Hexadecimal fields.** `UnicodeData.txt`'s code points stay text (0.906 of zstd -3).
- **Entropy coding of the numbers.** Varints for zstd; rANS per column, as aqr-obj does, would
  code them better.

## Tried and rejected

- **LF instead of 0x00 ending the text fields** (2026-12-09), so that the `text` stream is
  `mostly_text` (aqr-wrt allows 1 byte in 1000 that is not text; a zero byte per field is far
  over) and reaches the text path. It does: the stream is then taken as a log by aqr-log (the
  chain exists for `Kind::Text` streams). Measured by archiving the `text` stream of the first
  30 MB of Land Registry `pp-2023.csv` (19.95 MB of it, zero bytes made LF) through `aqr`:
  2,548,293 -> 2,514,389 B (-1.3% of the stream, -1.0% of the 3.27 MB archive), but the stream's
  time 0.26 -> 0.7-1.0 s (the file's 1.7 s becomes about 2.4 s) and heap peak 44 -> 75-87 MB.
  ghcn_daily_centralpark: 33,482 -> 33,496 B (nothing). The other corpus files are numeric or
  not taken as tables. Not worth +40% time for 1%; it would also change the format (the decoder
  reads to LF; fields holding LF or NUL need an escape) and so the module.
