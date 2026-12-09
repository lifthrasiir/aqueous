# aqr-iso

ISO 9660 and UDF images (CD, DVD and BD images; the UDF bridge discs of Windows) read into their
files: a file system of aqr-disk (`FS`), which takes the image apart into the contents of the
files and the rest ([../aqr-disk/FORMAT.md](../aqr-disk/FORMAT.md)), all of an image or a
partition of it. There is no module: each file's contents become a content of the archive,
recompressed by their formats (a PE file by aqr-exe, a ZIP archive by aqr-zip) and stored once
where the same files are archived along with it. `FORMAT.md` tells what is read and how.

```sh
cargo run --release -p aqr-iso --example aqr-iso-check -- [-v] [-z] IMAGE...   # files found, rebuilt, zstd -3 of the rest
powershell -File codecs/aqr-iso/scripts/gen-fixtures.ps1                      # tests/data from Windows' IMAPI2
```

## What is taken

- **UDF** (ECMA-167 as OSTA UDF profiles it), 2048-byte blocks: physical partitions, and the
  metadata partitions of UDF 2.50 on (Blu-ray discs, IMAPI2's UDF 2.50 images).
- **ISO 9660**: the primary volume descriptor's tree and the supplementary ones' (Joliet).

Where several trees give the same extent, UDF's name is taken, then Joliet's, then ISO 9660's; the
names give the contents their kinds.

Not taken: virtual and sparable partitions (UDF 1.50 on, of discs written in packets), inline
files (none in the images at hand), El Torito's boot images that no tree names, Rock Ridge's
names, ISO 9660's extended attribute records and interleaved files, raw
sectors (2352-byte images of CDs: `docs/other-projects.md` §7).

## Results

On an AMD Ryzen 7 9700X through `cargo aqr` (all threads, level mid, 2026-10-30), the Windows Server
2008 R2 evaluation DVD (3,166,840,832 bytes, 996 files in UDF):

| | before | after |
|---|---|---|
| archived, time, peak working set | 2,777.6 MB, 19.5 s, 2.04 GB | 2,776.9 MB, 17.9 s, 1.82 GB |

It gains little by itself, as 89% of the DVD is `sources/install.wim` and `boot.wim`: what the
image gives is these as files of their own, which aqr-wim takes apart (the DVD then archives to
2,483.1 MB). The rest is 6.9 MB, 318 KB at zstd -3; reading the trees takes a millisecond.

UDF 2.50 images, made by IMAPI2 (`FileSystemsToCreate = 4`, `UDFRevision = 0x250`, of
directories of the 10gb corpus), on the same machine (2026-12-09), before and after the metadata
partition was read (the image was taken as it is before, its files found by scanning it):

| | archived before -> after | time | resident peak |
|---|---|---|---|
| OpenOffice.org 3 (399.3 MB, 3,421 files) | 88.54 -> 88.39 MB | 36.3 -> 14.6 s | 1.72 -> 1.40 GB |
| VideoLAN (106.0 MB, 694 files) | 22.55 -> 20.55 MB | 6.2 -> 2.3 s | 511 -> 504 MB |

The heap peak grows as the files are made in parallel (430 -> 936 MB, 204 -> 318 MB), as of a
UDF 2.01 image of the same files (88.38 MB, 12.7 s, 790 MB). Testing them takes 1.50 -> 1.15 s
and 0.39 -> 0.28 s.

## Tests

`cargo rt -p aqr-iso`:

- The fixtures of IMAPI2 (ISO 9660 alone, with Joliet, with Joliet and UDF 1.02, UDF 2.01 and
  2.50), rebuilt through aqr-disk; UDF 2.50's through its metadata file's mirror too.
- Images cut short and changed bytes.

How extents are laid out is aqr-disk's to test.

## Left

- **UDF 1.50 on.** Virtual and sparable partitions are not read (no image of them at hand;
  IMAPI2 makes neither, nor UDF 2.60). Inline files (an ICB's allocation type 3) are left in the
  rest: none of IMAPI2's images nor the Windows DVD has one.
- **El Torito.** A boot image no tree names (the Windows DVD's 1.4 MB EFI floppy, a copy of
  `efi/microsoft/boot/efisys.bin`) is left in the rest; of its 318 KB at zstd -3 at most.
- **Rock Ridge.** Its `NM` names are not read: the images at hand have Joliet's names.
- **Raw CD sectors.** 2352-byte images (sync, headers, ECC) are not read.
- **ISO 9660 extras.** Extended attribute records and interleaved files are not read.
